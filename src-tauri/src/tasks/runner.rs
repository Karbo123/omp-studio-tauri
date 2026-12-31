// TSP 任务的运行时：一个任务 = 一个项目目录 + 一个 omp 会话 + （存活时）一个伪终端里的交互式 omp（TspSession）。
// 状态来自 omp 发来的节点树和 OSC 7501；状态机是 machine.rs。和 Electron 版 src/main/tasks/tsp-runner.ts 对齐。
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::features::history::session_tree::LeafOverride;
use crate::tsp::command_reply::{command_replies, fresh_replies, reply_mark};
use crate::tsp::commands::{TspCommands, TspCommandsHost};
use crate::tsp::composer::{
    catalog_thinking_levels, clear_editor_event, find_composer_editor_any, find_message_target,
    foreign_editor_text, has_queued_follow_up_messages, merge_composer_info,
    message_delivery_observed, to_task_thinking_level, user_message_count, ComposerEditor,
    ComposerInfo, MessageTarget, TSP_COMPOSER_UNAVAILABLE,
};
use crate::tsp::document::{DocBlob, DocumentSnapshot, TspDocument};
use crate::tsp::goal::{GoalCompletionTracker, GOAL_COMPLETE_SETTLE_MS};
use crate::tsp::image_paste::{
    append_editor_event, editor_draft, follow_up_image_key, image_paste_keys, image_paste_parts,
    queued_follow_up_draft, strip_queue_edit_prefix, ImagePart,
};
use crate::tsp::queue::{
    pop_order, queue_items, validate_reorder, without_item, QueuedItem, QueuedKind,
};
use crate::tsp::run_status::{apply_run_status, begin_run, observe_gate, turn_result, RunSignal};
use crate::tsp::session::{
    LaunchSpec, TspSession, TspSessionBatch, TspSessionCallbacks, TspSessionExit, TspSessionOptions,
};
use crate::tsp::session_files::{
    hold_session_file, read_session_snapshot, total_usage, SessionFileHold, SessionFileSnapshot,
    SessionTotals,
};
use crate::tsp::subagent_revival::SubagentRevivalWatch;
use crate::tsp::task_status::{
    derive_task_status, has_running_work, resolve_task_status, TspStatusInfo, WaitKind,
};

use super::machine::{transition, MachineInput, MachineState};
use super::registry::{path_key, Project, TaskPersistError, TaskRecord};

pub const TSP_ASK_DIALOG_ID: &str = "tsp-ask";
pub const TSP_APPROVAL_DIALOG_ID: &str = "tsp-approval";
pub const TSP_MODAL_DIALOG_ID: &str = "tsp-modal";
/// 面板开着时往 omp 发消息的 reject 消息（渲染进程按 `screen_open` 识别后给文案）。
pub const TSP_SCREEN_OPEN: &str =
    "screen_open: an omp panel (such as the Agent Hub) is open; close it before sending";
const INITIAL_COLS: u16 = 100;
const COMPOSER_TIMEOUT_MS: u64 = 30_000;
/// 一次输入框确认（填字、挂图、提交、清空）的上限。
const CONFIRM_TIMEOUT_MS: u64 = 5_000;
/// 取回 omp 输入框里的草稿（读文字/图片 → `edit` 清空 → 等清空确认）的上限。
const TAKE_EDITOR_TIMEOUT_MS: u64 = 3_000;
/// 按 Esc 后 omp 把排队消息写回自己输入框的上限。
const QUEUE_RESTORE_MS: u64 = 3_000;
/// 主进程操作排队消息时，每次发 omp 的取回键到它把消息放进输入框的上限。
const QUEUE_DEQUEUE_MS: u64 = 3_000;
/// 工作流刚结束、omp 可能马上把结果送回会话并开一轮：等一小会儿再发等待工作流的消息，避免抢在结果那一轮前面。
const DEFERRED_PROMPT_SETTLE_MS: u64 = 700;
/// 模型选择器打开时后台现读目录的最小间隔（和主进程模型目录缓存的 30 秒 TTL 对齐）。
const MODEL_CATALOG_REFRESH_TTL: Duration = Duration::from_secs(30);
/// 发出一条等待工作流的消息后，等它真的开一轮（或被处理）的上限；超过就允许继续处理下一条。
const DEFERRED_TURN_WAIT_MS: u64 = 3_000;
/// 旁路提问选了别的模型时，问完换回前的宽限：刚发出去、状态还没变成 running 的一小段（免得提前换回，把提问换成旧模型）。
const BTW_RESTORE_GRACE_MS: u64 = 1_500;
/// 旁路提问卡死时等换回的上限：超过就放弃（真换回会把还在跑的提问打断），下次提问时兜底。
const BTW_RESTORE_GIVE_UP_SECS: u64 = 2 * 60 * 60;
/// 最近的终端标题留几条（PR 号只从 omp 自己的标题里取）。
const TERMINAL_TITLES_KEPT: usize = 8;

/// 新任务默认值（omp 对这个项目的 `modelRoles.default` / `defaultThinkingLevel`）：任务记录没指定模型时显示。
#[derive(Clone, Debug, Default)]
pub struct NewTaskDefaults {
    pub model: Option<String>,
    pub thinking_level: Option<String>,
    /// omp 自己选的默认模型（`modelRoles.default` 没设置时兜底）。
    pub omp_default: Option<Value>,
}

/// 会话标题：首条用户消息的第一行，超过 60 个字符时截到 59 个加 `…`。
pub(crate) fn title_from_prompt(text: &str) -> String {
    let first_line = text
        .split(['\r', '\n'])
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim();
    let chars: Vec<char> = first_line.chars().collect();
    if chars.len() > 60 {
        format!("{}…", chars[..59].iter().collect::<String>().trim_end())
    } else {
        chars.into_iter().collect()
    }
}

/// Windows 控制台标题（`Administrator: C:\…\cmd.exe`、`Windows PowerShell`）：omp 跑工具时起的进程改的，不是任务标题。
pub(crate) fn looks_like_console_title(title: &str) -> bool {
    let title = title.trim();
    let rest = match title.split_once(": ") {
        Some((prefix, rest))
            if !prefix.is_empty() && prefix.len() <= 32 && !prefix.contains(['\\', '/']) =>
        {
            rest
        }
        _ => title,
    };
    if rest.eq_ignore_ascii_case("Windows PowerShell") {
        return true;
    }
    let Some((path, _command)) = rest.split_once(" - ") else {
        return is_console_executable(rest);
    };
    is_console_executable(path)
}

fn is_console_executable(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".exe", ".com", ".cmd", ".bat"]
        .iter()
        .any(|extension| lower.ends_with(extension))
        && (path.chars().nth(1) == Some(':'))
}

/// 从弱到强的思考档位（`off`/`auto` 不是 effort）。
const EFFORT_ORDER: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

fn clamp_thinking_level(level: &str, levels: &[String]) -> Option<String> {
    if levels.iter().any(|candidate| candidate == level) {
        return Some(level.to_string());
    }
    let rank = |value: &str| EFFORT_ORDER.iter().position(|effort| *effort == value);
    let from = rank(level)?;
    let mut best: Option<(usize, usize)> = None;
    for candidate in levels {
        let Some(at) = rank(candidate) else {
            continue;
        };
        let distance = at.abs_diff(from);
        let replace = match best {
            None => true,
            Some((best_distance, best_at)) => {
                distance < best_distance || (distance == best_distance && at < best_at)
            }
        };
        if replace {
            best = Some((distance, at));
        }
    }
    best.and_then(|(_, at)| EFFORT_ORDER.get(at).map(|effort| (*effort).to_string()))
}

/// 新任务默认值 → 目录里的模型和实际会被 omp 采用的思考档位。
pub fn resolve_new_task_defaults(
    defaults: &NewTaskDefaults,
    catalog: &[Value],
) -> (Option<Value>, Option<String>) {
    let matches_role = |model: &Value, role: &str| -> bool {
        let Some(key) = model.get("key") else {
            return false;
        };
        let provider = key
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let model_id = key
            .get("modelId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let id = format!("{provider}/{model_id}");
        role == id || role.starts_with(&format!("{id}:"))
    };
    let bare_match = |role: &str| -> Option<Value> {
        let wanted = role.split(':').next().unwrap_or(role).to_ascii_lowercase();
        let hits: Vec<&Value> = catalog
            .iter()
            .filter(|model| {
                model
                    .get("key")
                    .and_then(|key| key.get("modelId"))
                    .and_then(Value::as_str)
                    .is_some_and(|model_id| model_id.to_ascii_lowercase() == wanted)
            })
            .collect();
        (hits.len() == 1).then(|| hits[0].clone())
    };
    let model = match defaults.model.as_deref() {
        Some(role) => catalog
            .iter()
            .find(|model| matches_role(model, role))
            .cloned()
            .or_else(|| bare_match(role)),
        None => defaults.omp_default.as_ref().and_then(|omp| {
            let key = omp.get("key")?;
            let provider = key.get("provider").and_then(Value::as_str)?;
            let model_id = key.get("modelId").and_then(Value::as_str)?;
            catalog
                .iter()
                .find(|model| matches_role(model, &format!("{provider}/{model_id}")))
                .cloned()
        }),
    };
    let Some(model) = model else {
        let configured = defaults
            .thinking_level
            .as_deref()
            .filter(|level| *level != "off")
            .and_then(|level| to_task_thinking_level(Some(level)))
            .map(str::to_string)
            .or_else(|| {
                defaults
                    .omp_default
                    .as_ref()
                    .and_then(|omp| omp.get("thinkingLevel"))
                    .and_then(Value::as_str)
                    .and_then(|level| to_task_thinking_level(Some(level)))
                    .map(str::to_string)
            });
        return (None, configured);
    };
    let mut levels = vec!["auto".to_string()];
    if let Some(efforts) = model.get("thinkingEfforts").and_then(Value::as_array) {
        levels.extend(efforts.iter().filter_map(Value::as_str).map(str::to_string));
    } else {
        levels.extend(EFFORT_ORDER.iter().map(|effort| (*effort).to_string()));
    }
    let configured = defaults
        .thinking_level
        .as_deref()
        .filter(|level| *level != "off")
        .and_then(|level| to_task_thinking_level(Some(level)))
        .map(str::to_string)
        .or_else(|| {
            defaults
                .omp_default
                .as_ref()
                .and_then(|omp| omp.get("thinkingLevel"))
                .and_then(Value::as_str)
                .and_then(|level| to_task_thinking_level(Some(level)))
                .map(str::to_string)
        });
    let thinking_level = configured.and_then(|level| clamp_thinking_level(&level, &levels));
    (Some(model), thinking_level)
}

/// `leftSessionFiles`：`to` 本身不算（撤销回溯回到了它），`left` 是这次留下的；没变化为 None。
fn next_left_session_files(
    current: Option<&[String]>,
    to: &str,
    left: Option<&str>,
) -> Option<Vec<String>> {
    let base = current.unwrap_or_default();
    let to_key = path_key(to);
    let mut next: Vec<String> = base
        .iter()
        .filter(|file| path_key(file) != to_key)
        .cloned()
        .collect();
    if let Some(left) = left {
        if !next.iter().any(|file| path_key(file) == path_key(left)) {
            next.push(left.to_string());
        }
    }
    if next.len() == base.len() && next.iter().zip(base).all(|(a, b)| a == b) {
        None
    } else {
        Some(next)
    }
}

/// 子代理记录 / 工作流可能落在当前会话旁，也可能落在回溯前的会话、fork 的父会话旁：
/// omp 换会话文件时旧记录不会搬过来。按「当前 → 回溯前 → 父会话」去重。
pub fn candidate_session_files(record: &TaskRecord, current: Option<&str>) -> Vec<String> {
    fn add(files: &mut Vec<String>, file: &str) {
        if !files.iter().any(|existing| existing == file) {
            files.push(file.to_string());
        }
    }
    let mut files: Vec<String> = Vec::new();
    if let Some(current) = current {
        add(&mut files, current);
    }
    if let Some(left) = &record.left_session_files {
        for file in left {
            add(&mut files, file);
        }
    }
    if let Some(fork_from) = &record.fork_from {
        add(&mut files, fork_from);
    }
    files
}

/// 自己占着 omp 输入框（或正在取走文字）的标记；drop 时释放，失败路径也不会漏。
/// 和参考版 `#releaseEditor` 一样，最后一个占用放开后立刻检查 omp 的输入框：
/// 操作期间出现的预填（如 `/plan`）不会被下一次文档变化补上，得在这里搬走。
struct EditorClaim(Arc<TspRunner>);

impl Drop for EditorClaim {
    fn drop(&mut self) {
        let remaining = self.0.editor_claims.fetch_sub(1, Ordering::SeqCst) - 1;
        if remaining == 0 {
            self.0.sync_editor_prefill_now();
        }
    }
}

/// 通用回填取走文字期间挡重复触发；和参考版 `.finally(() => { #takingEditor = false })` 一样，
/// 读失败、等待超时甚至回调里 panic 时也放开。
struct TakingEditorReset<'a>(&'a AtomicBool);

impl Drop for TakingEditorReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// `to` 的父会话是 `from`，或反过来：omp 19.2 回溯 / 撤销回溯换文件。
fn is_rewind_switch(from: &str, to: &str) -> bool {
    let header = |file: &str| {
        crate::features::history::session_header::read_session_header(std::path::Path::new(file))
            .ok()
            .flatten()
    };
    let (Some(from_header), Some(to_header)) = (header(from), header(to)) else {
        return false;
    };
    let parent_is = |parent: Option<&str>, file: &str| {
        parent.is_some_and(|parent| path_key(parent) == path_key(file))
    };
    parent_is(to_header.parent_session.as_deref(), from)
        || parent_is(from_header.parent_session.as_deref(), to)
}

fn session_file_missing(file: &str) -> bool {
    match std::fs::metadata(file) {
        Err(error) => matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ),
        Ok(_) => false,
    }
}

/// 运行中"等这一轮结束再发"：交给 omp 的 `/queue`；命令 / shell / eval 原样发。
pub fn follow_up_text(text: &str) -> String {
    if text.starts_with(['/', '!', '$']) {
        text.to_string()
    } else {
        format!("/queue {text}")
    }
}

/// 会话 id → 会话文件（工作流父会话链里 ID 形态的 `parentSession`）；找不到为 None。
pub type SessionFileResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// 任务运行时对池的依赖：持久化、事件、启动参数。
pub trait RunnerHost: Send + Sync {
    fn persist(&self, id: &str, patch: Value) -> Result<TaskRecord, String>;
    /// 保留“会话文件属于别的任务”这个类型（任务记录要原样保留）；默认按普通错误处理。
    fn persist_typed(&self, id: &str, patch: Value) -> Result<TaskRecord, TaskPersistError> {
        self.persist(id, patch).map_err(TaskPersistError::Message)
    }
    fn is_foreground(&self, id: &str) -> bool;
    fn on_state(&self, state: Value);
    fn on_batch(&self, batch: Value);
    fn on_btw(&self, payload: Value);
    fn on_notice(&self, notice: Value);
    fn on_composer_prefill(&self, draft: Value);
    fn build_launch(&self, record: &TaskRecord, project: &Project) -> Result<LaunchSpec, String>;
    /// 模型目录（omp models --json），任务状态里的模型名按它换成完整 ModelOption。
    /// refresh = true 时绕过缓存现读：打开模型选择器时用，新登录 / 新加的 provider 要出现。
    fn model_catalog(&self, refresh: bool) -> Vec<Value>;
    /// 启动缓存里上次的模型目录：活的目录还没读到时按它认模型（参考版 `knownModels`）；默认没有。
    fn known_models(&self) -> Vec<Value> {
        Vec::new()
    }
    /// omp 对这个项目的新任务默认值（任务记录没有模型时用来显示）。
    fn new_task_defaults(&self, _project: &Project) -> Option<NewTaskDefaults> {
        None
    }
    fn assert_can_start(&self) -> Result<(), String>;
    fn appearance(&self) -> (bool, bool);
    /// 等 omp 启动默认值写完（任务进程用到它）：同步阻塞，默认不等。
    fn await_startup_defaults(&self, _timeout: Duration) {}
    /// 会话文件是否正被别的 omp 进程占着；默认不检查（测试 / 无租约的实现）。
    fn session_in_use(&self, _session_file: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// 任务会话（含父会话链）里关联的 workflow runs；默认不读（测试 / 无工作流目录的实现）。
    fn workflow_runs(&self, _cwd: &str, _session_file: Option<&str>) -> Vec<Value> {
        Vec::new()
    }
    /// 这个任务当前是否该接管已消失 owner 的活动 workflow run（返回 `(runId, 旧 owner)`）。
    fn pending_workflow_adoptions(&self, _task_id: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    /// 只读扫描项目里属于 `owner_ids` 的活动 run（回溯换文件后立即转移用）。
    fn active_workflow_runs(&self, _cwd: &str, _owner_ids: &[String]) -> Vec<(String, String)> {
        Vec::new()
    }
    /// 回溯换文件（含撤销回溯）时把离开的会话文件里的标签继承给新会话文件；默认不处理。
    fn inherit_session_tags(&self, _from_file: &str, _to_file: &str) {}
    /// 带图 prompt 的图片根目录：会话里的 `<IMG path>` 会一直引用，正式任务用 userData 里的持久目录。
    fn staged_images_root(&self) -> std::path::PathBuf {
        crate::tsp::image_paste::legacy_staged_images_root()
    }
    /// omp 的 `app.message.dequeue` 当前绑定的键序列（主进程操作排队消息时往伪终端写）；默认 Alt+Up。
    fn queue_dequeue_keys(&self) -> Vec<String> {
        vec!["\x1b[1;3A".to_string()]
    }
}

struct FinalSnapshot {
    seq: u64,
    document: DocumentSnapshot,
    blobs: HashMap<String, DocBlob>,
}

pub struct TspRunner {
    pub id: String,
    pub project: Project,
    host: Arc<dyn RunnerHost>,
    record: Mutex<TaskRecord>,
    machine: Mutex<MachineState>,
    session: Mutex<Option<Arc<TspSession>>>,
    final_snapshot: Mutex<Option<FinalSnapshot>>,
    seq_base: AtomicU64,
    /// 进程代数：每次启动 / 关闭都加一；旧进程的批次和退出回调按代数丢弃。
    generation: AtomicU64,
    /// 关闭代次：start 进来时记下，close 一旦发生就作废尚未落地的启动（提前等闸门 / 握手）。
    closed_at: AtomicU64,
    /// 队列提交在途：文本 / 带图 prompt 和“处理队列”共用，后到的发送等前一次 /submit 落定。
    submit_gate: Mutex<()>,
    /// 带图片的 followUp（`/queue`）排队原稿：omp 19.4.8 的 Edit / Esc 退回输入框时只回文字、丢图，
    /// `take_editor_text` 按文字认领回来，把原来的图片和占位补回草稿。
    queued_follow_up_images: Mutex<Vec<QueuedFollowUpImage>>,
    /// 刚点了排队消息的 Edit（or Esc 取回）的时间：只有这次预填才认领上面记的原稿，别把普通预填（Ctrl+R 等）也配上旧图。
    queue_edit_pending: Mutex<Option<Instant>>,
    /// 重排队列期间把 TSP 批次压在主进程里，等 omp 取空队列再重新入队到目标数量后合成一批推给界面，
    /// 避免渲染进程看到 3 → 2 → 1 → 0 → 3 的回退 / 闪动。
    queue_batch_hold: Mutex<QueueBatchHold>,
    last_active: AtomicI64,
    run_started_at: AtomicI64,
    stop_requested: AtomicBool,
    signal: Mutex<RunSignal>,
    last_nodes: Mutex<TspStatusInfo>,
    /// omp 报的当前会话文件：外层 None = 还没报过（用任务记录里的），Some(None) = omp 清空了它。
    pending_session_file: Mutex<Option<Option<String>>>,
    composer: Mutex<Option<ComposerInfo>>,
    composer_facts: Mutex<crate::tsp::facts::ComposerFacts>,
    todo_phases: Mutex<Vec<Value>>,
    workflows: Mutex<Vec<Value>>,
    workflow_read_at: Mutex<Option<Instant>>,
    /// 最近一次尝试把旧 owner 的 run 接管过来的时间（按 runId:owner 限速，避免每秒重发命令）。
    workflow_adopt_attempts: Mutex<HashMap<String, Instant>>,
    catalog: Mutex<Vec<Value>>,
    /// 模型选择器打开时后台现读目录：同时只跑一个，最多每 30 秒一次；结果通过 apply_model_catalog 推给任务。
    catalog_refreshing: AtomicBool,
    catalog_refreshed_at: Mutex<Option<Instant>>,
    /// 新任务默认值（记录没有模型时显示）。
    new_task_default: Mutex<Option<NewTaskDefaultResolved>>,
    workspace_dirs: Mutex<Vec<String>>,
    /// 本会话被 /命令改过的开关值（null = 没动过，界面用配置默认值补）。
    session_toggles: Mutex<Value>,
    /// 上一次读到的回话 key（参考版 `#replies` 的 key 集合）：只读新出现的那些。
    seen_replies: Mutex<HashSet<String>>,
    goal_fact: Mutex<Option<crate::tsp::goal::GoalFact>>,
    goal_record: Mutex<Option<crate::tsp::goal::GoalRecord>>,
    goal: Mutex<Option<Value>>,
    goal_fallback: Mutex<String>,
    goal_completion: Arc<GoalCompletionTracker>,
    /// 刚在选择器里选的模型：目录里有重名的显示名时以它为准。
    chosen_key: Mutex<Option<(String, String)>>,
    /// 正在用 omp 的模型选择器内部切模型：期间界面隐藏那个选择器浮层。
    model_switching: AtomicBool,
    /// 切思考强度时实际转过一圈看到的档位（`provider/model-id` → 档位）。
    observed_levels: Mutex<HashMap<String, Vec<String>>>,
    /// 运行中（omp 流式生成时 TSP 的 thinking.cycle 会被忽略）用户选的思考档位：立即覆盖 TaskState、
    /// 写进任务记录，等 omp 可交互（工具阶段 / 本轮结束）再在后台真正切过去。
    pending_thinking_level: Mutex<Option<String>>,
    pending_thinking_scheduled: AtomicBool,
    pending_thinking_retry_at: Mutex<Option<Instant>>,
    /// `/slow` 的状态：omp 没有状态节点，按 toast 记；一开始未知，当关。
    slow_enabled: AtomicBool,
    /// 会话文件里 omp 记的标题（去掉了图标字形；可能带 ` · #12` 后缀）。
    session_title: Mutex<Option<String>>,
    /// 标题里的 PR 号（TaskState.prNumber）。
    pr_number: Mutex<Option<i64>>,
    /// 读会话文件的节流：文档每帧都变，标题/账号/备用模型不需要每帧读。
    title_read_at: Mutex<Option<Instant>>,
    /// 占住的会话文件读取器（和用量、会话树共用）；文件换了就换一个。
    held_session_file: Mutex<Option<(String, SessionFileHold)>>,
    /// omp 报的会话文件已经挂在别的任务上：记录不改，同一个文件不重试、不重复记日志。
    taken_session_file: Mutex<Option<String>>,
    persisting_session_file: AtomicBool,
    /// 标题的来源：用户改名之后（既不是空、也不是下面两个）omp 的标题不再覆盖。
    provisional_title: Mutex<Option<String>>,
    adopted_title: Mutex<Option<String>>,
    /// 最近几次终端标题（OSC 0/2）原文，只用来取 PR 号；别的进程的标题会夹在中间。
    terminal_titles: Mutex<Vec<String>>,
    /// 会话文件里记的在用备用模型（TaskState.fallbackModel）。
    fallback_model: Mutex<Option<String>>,
    /// 会话文件里记的在用订阅账号（TaskState.credentialPins）。
    credential_pins: Mutex<BTreeMap<String, String>>,
    /// 会话文件里累计的 token 分项和请求数（TaskState.sessionUsage 的 token/requests/wholeTokens）。
    session_totals: Mutex<Option<SessionTotals>>,
    /// 会话文件里当前分支上 omp 会选的模型（`provider/model-id`）：重名模型靠它认 provider。
    session_model: Mutex<Option<(String, String)>>,
    /// 被主代理用 IRC 唤醒、又在跑的子代理（TaskState.revivedSubagents）。
    revival: Arc<SubagentRevivalWatch>,
    /// 子代理开始跑的时刻（TaskState.agentStartedAt）。
    agent_started_at: Mutex<Value>,
    /// 最近一次文档扫描里有没有还在跑的工具/子代理（restartable 用）。
    running_work: AtomicBool,
    /// `/tree` 回溯后文件还没写新条目时的叶子位置：(会话文件, override)；文件未知时外层的 None。
    leaf_override: Mutex<Option<(Option<String>, LeafOverride)>>,
    /// /btw 镜像（BtwHistoryRecord 的 JSON），按 createdAt 从新到旧。
    btw_records: Mutex<Vec<Value>>,
    btw_seq: AtomicU64,
    btw_closed_overlay: Mutex<Option<String>>,
    /// 便签（omp 19 的 `sf:id`）绑定的话题：提问时绑上（新出现的那张就是这一问），没绑过的按第一问的文字在镜像里找。
    /// 存第一问，防止节点 id 被别的便签复用（参考版 `#noteRecords`）。
    btw_note_records: Mutex<HashMap<String, (String, String)>>,
    btw_driving: AtomicBool,
    /// 面板给旁路提问选的模型换上去之后、问完要换回的存档（一次提问一份）。
    btw_restore: Mutex<Option<BtwModelRestore>>,
    btw_restore_seq: AtomicU64,
    /// 待发送消息队列（TaskState.deferredPrompts）：运行中的“稍后”和工作流确认“否”的消息共用。
    deferred_prompts: Mutex<Vec<DeferredPrompt>>,
    deferred_seq: AtomicU64,
    /// 已经安排了一次延迟检查（避免每个 TSP 帧都起线程）。
    deferred_flush_scheduled: AtomicBool,
    /// 用户按了停止：留在 Studio 队列里的消息不自动发送，等用户明确操作（防止停止后又自动开新一轮）。
    paused_deferred: AtomicBool,
    /// 发出去一条等待工作流的消息后，等工作流结果那一轮开始/结束（或者超时），再发下一条。
    deferred_pending_turn: Mutex<Option<DeferredPendingTurn>>,
    /// 界面操作对 omp 输入框的占用（自己读 / 写输入框时通用回填让开）。
    editor_claims: AtomicUsize,
    /// 通用回填正在取走 omp 输入框里的文字（取走 → 清空确认之间不重复触发）。
    taking_editor: AtomicBool,
    /// 界面操作队列（切模型、切思考强度、压缩……一次只做一个）。
    ui_lock: Mutex<()>,
    /// 上一次发布出去的 loaderText / restartable（变了才补发）。
    published_loader: Mutex<Option<String>>,
    published_restartable: AtomicBool,
    /// 正在起进程（对账时不能把启动中的任务当成没进程）。
    starting: AtomicBool,
    /// 自己（构造 SubagentRevivalWatch 的回调用）。
    self_ref: Arc<Mutex<Option<Weak<TspRunner>>>>,
    disposed: AtomicBool,
    start_lock: Mutex<()>,
}

#[derive(Clone, Debug)]
struct NewTaskDefaultResolved {
    model: Option<Value>,
    thinking_level: Option<String>,
}

#[derive(Clone, Debug)]
struct QueuedFollowUpImage {
    key: String,
    draft: Value,
}

#[derive(Clone, Debug)]
struct DeferredPromptModel {
    provider: String,
    model_id: String,
    name: String,
}

#[derive(Clone, Debug)]
struct DeferredPrompt {
    id: String,
    /// 发给 omp 的文字（文件槽已换成路径；图片位置保留 `[Image #n]` 标记）。
    text: String,
    images: Vec<(String, String)>,
    created_at: i64,
    /// 按下发送键时输入框里的模型；None = 不切换，沿用发送时的当前模型。
    model: Option<DeferredPromptModel>,
    /// 按下发送键时输入框里的思考档位；None = 不切换。
    thinking_level: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct DeferredPendingTurn {
    since: Instant,
    previous_turn_end: Option<i64>,
}

/// 主进程操作排队消息时取回的一条：原文稿（文字 + 图片占位/图片）和它在原队列里的位置（失败时按原顺序放回）。
#[derive(Clone, Debug)]
struct WithdrawnQueueItem {
    id: String,
    kind: QueuedKind,
    index: usize,
    draft: Value,
}

enum QueueChange<'a> {
    Remove { item_id: &'a str },
    Edit { item_id: &'a str },
    Reorder { ordered_ids: &'a [String] },
}

#[derive(Default)]
struct QueueBatchHold {
    active: bool,
    target_len: usize,
    saw_empty: bool,
    reached: bool,
    first_seq: Option<u64>,
    messages: Vec<Value>,
}

impl QueueBatchHold {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn observe_len(&mut self, len: usize) {
        if !self.active {
            return;
        }
        if len == 0 {
            self.saw_empty = true;
        }
        if self.saw_empty && len == self.target_len {
            self.reached = true;
        }
    }
}

/// 重排失败 / 提前返回时把已经压住的批次补发出去，避免界面丢掉这一段更新。
struct QueueHoldGuard {
    runner: Arc<TspRunner>,
    armed: bool,
}

impl Drop for QueueHoldGuard {
    fn drop(&mut self) {
        if self.armed {
            self.runner.flush_queue_hold();
        }
    }
}

fn draft_images(draft: &Value) -> Vec<(String, String)> {
    let Some(images) = draft.get("images").and_then(Value::as_array) else {
        return Vec::new();
    };
    images
        .iter()
        .filter_map(|image| {
            let mime = image.get("mimeType").and_then(Value::as_str)?;
            let data = image.get("data").and_then(Value::as_str)?;
            Some((mime.to_string(), data.to_string()))
        })
        .collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

fn task_error(kind: &str, message: impl Into<String>) -> Value {
    json!({ "kind": kind, "message": message.into() })
}

fn matches_model_key(model: &Value, provider: &str, model_id: &str) -> bool {
    let key = model.get("key");
    key.and_then(|key| key.get("provider"))
        .and_then(Value::as_str)
        == Some(provider)
        && key
            .and_then(|key| key.get("modelId"))
            .and_then(Value::as_str)
            == Some(model_id)
}

fn model_key(model: &Value) -> Option<(String, String)> {
    let key = model.get("key")?;
    Some((
        key.get("provider")?.as_str()?.to_string(),
        key.get("modelId")?.as_str()?.to_string(),
    ))
}

/// 目录里没有、又只用来显示时按名字造一个模型（对应参考版 `#resolveModel` 的占位）。
fn placeholder_model(provider: &str, name: &str) -> Value {
    json!({
        "key": { "provider": provider, "modelId": name },
        "name": name,
        "contextWindow": null,
        "reasoning": false,
        "acceptsImages": false,
        "maxTokens": null,
        "thinkingEfforts": null,
        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
        "intelligence": null,
        "catalogTps": null,
    })
}

/// 任务记录里的模型（参考版构造时解析好的 `#model`）：目录里有就用目录里的，没有时按记录的 provider/model-id 造占位。
fn own_model(record: &TaskRecord, catalog: &[Value]) -> Option<Value> {
    let key = record.model.as_ref()?;
    catalog
        .iter()
        .find(|model| matches_model_key(model, &key.provider, &key.model_id))
        .cloned()
        .or_else(|| Some(placeholder_model(&key.provider, &key.model_id)))
}

/// omp 输入框卡片上的模型名 → 模型。规则照参考版 `#resolveModel`：
/// 先按显示的模型名筛目录里的候选，重名时依次取刚选的、会话文件里当前的、任务记录里的，最后取第一个候选；
/// 目录里没有时按名字造一个只显示用的占位（provider 为空）。
fn resolve_model(
    record: &TaskRecord,
    composer: Option<&ComposerInfo>,
    catalog: &[Value],
    chosen: Option<&(String, String)>,
    session_model: Option<&(String, String)>,
) -> Option<Value> {
    let Some(name) = composer.and_then(|info| info.model_name.as_deref()) else {
        return own_model(record, catalog);
    };
    let mut candidates: Vec<&Value> = catalog
        .iter()
        .filter(|model| {
            model
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|catalog_name| {
                    crate::tsp::composer::shown_name_matches(catalog_name, name)
                })
        })
        .collect();
    // 记录里的模型也按显示名参与候选（目录可能比记录的模型旧）。
    let own = own_model(record, catalog);
    if let Some(own) = own.as_ref() {
        let own_name_matches =
            own.get("name")
                .and_then(Value::as_str)
                .is_some_and(|catalog_name| {
                    crate::tsp::composer::shown_name_matches(catalog_name, name)
                });
        let own_key = model_key(own);
        let already = candidates
            .iter()
            .any(|candidate| model_key(candidate) == own_key);
        if own_name_matches && !already {
            candidates.push(own);
        }
    }
    let record_key = record
        .model
        .as_ref()
        .map(|key| (key.provider.clone(), key.model_id.clone()));
    for key in [chosen, session_model, record_key.as_ref()]
        .into_iter()
        .flatten()
    {
        if let Some(hit) = candidates
            .iter()
            .find(|model| matches_model_key(model, &key.0, &key.1))
        {
            return Some((*hit).clone());
        }
    }
    if let Some(first) = candidates.first() {
        return Some((*first).clone());
    }
    Some(placeholder_model("", name))
}

fn thinking_levels_of(model: &Value) -> Value {
    catalog_thinking_levels(model)
}

impl TspRunner {
    pub fn new(record: TaskRecord, project: Project, host: Arc<dyn RunnerHost>) -> Arc<Self> {
        let last_active = record.updated_at;
        let self_ref: Arc<Mutex<Option<Weak<TspRunner>>>> = Arc::new(Mutex::new(None));
        let revival = SubagentRevivalWatch::new({
            let self_ref = Arc::clone(&self_ref);
            move || {
                let runner = self_ref.lock().as_ref().and_then(Weak::upgrade);
                if let Some(runner) = runner {
                    runner.publish();
                }
            }
        });
        let runner = Arc::new(Self {
            id: record.id.clone(),
            project,
            host,
            record: Mutex::new(record),
            machine: Mutex::new(MachineState::default()),
            session: Mutex::new(None),
            final_snapshot: Mutex::new(None),
            seq_base: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            closed_at: AtomicU64::new(0),
            submit_gate: Mutex::new(()),
            queued_follow_up_images: Mutex::new(Vec::new()),
            queue_edit_pending: Mutex::new(None),
            queue_batch_hold: Mutex::new(QueueBatchHold::default()),
            deferred_prompts: Mutex::new(Vec::new()),
            deferred_seq: AtomicU64::new(0),
            deferred_flush_scheduled: AtomicBool::new(false),
            paused_deferred: AtomicBool::new(false),
            deferred_pending_turn: Mutex::new(None),
            last_active: AtomicI64::new(last_active),
            run_started_at: AtomicI64::new(0),
            stop_requested: AtomicBool::new(false),
            signal: Mutex::new(RunSignal::default()),
            last_nodes: Mutex::new(TspStatusInfo::default()),
            pending_session_file: Mutex::new(None),
            composer: Mutex::new(None),
            composer_facts: Mutex::new(crate::tsp::facts::ComposerFacts::default()),
            todo_phases: Mutex::new(Vec::new()),
            workflows: Mutex::new(Vec::new()),
            workflow_read_at: Mutex::new(None),
            workflow_adopt_attempts: Mutex::new(HashMap::new()),
            catalog: Mutex::new(Vec::new()),
            catalog_refreshing: AtomicBool::new(false),
            catalog_refreshed_at: Mutex::new(None),
            new_task_default: Mutex::new(None),
            workspace_dirs: Mutex::new(Vec::new()),
            session_toggles: Mutex::new(json!({
                "skillful": Value::Null,
                "extendedContext": Value::Null,
                "computer": Value::Null,
                "advisor": Value::Null,
                "browser": Value::Null,
                "prewalk": Value::Null,
            })),
            seen_replies: Mutex::new(HashSet::new()),
            goal_fact: Mutex::new(None),
            goal_record: Mutex::new(None),
            goal: Mutex::new(None),
            goal_fallback: Mutex::new(String::new()),
            goal_completion: Arc::new(GoalCompletionTracker::new()),
            chosen_key: Mutex::new(None),
            model_switching: AtomicBool::new(false),
            observed_levels: Mutex::new(HashMap::new()),
            pending_thinking_level: Mutex::new(None),
            pending_thinking_scheduled: AtomicBool::new(false),
            pending_thinking_retry_at: Mutex::new(None),
            slow_enabled: AtomicBool::new(false),
            session_title: Mutex::new(None),
            pr_number: Mutex::new(None),
            title_read_at: Mutex::new(None),
            held_session_file: Mutex::new(None),
            taken_session_file: Mutex::new(None),
            persisting_session_file: AtomicBool::new(false),
            provisional_title: Mutex::new(None),
            adopted_title: Mutex::new(None),
            terminal_titles: Mutex::new(Vec::new()),
            fallback_model: Mutex::new(None),
            credential_pins: Mutex::new(BTreeMap::new()),
            session_totals: Mutex::new(None),
            session_model: Mutex::new(None),
            revival,
            agent_started_at: Mutex::new(json!({})),
            running_work: AtomicBool::new(false),
            leaf_override: Mutex::new(None),
            btw_records: Mutex::new(Vec::new()),
            btw_seq: AtomicU64::new(0),
            btw_closed_overlay: Mutex::new(None),
            btw_note_records: Mutex::new(HashMap::new()),
            btw_driving: AtomicBool::new(false),
            btw_restore: Mutex::new(None),
            btw_restore_seq: AtomicU64::new(0),
            editor_claims: AtomicUsize::new(0),
            taking_editor: AtomicBool::new(false),
            ui_lock: Mutex::new(()),
            published_loader: Mutex::new(None),
            published_restartable: AtomicBool::new(false),
            starting: AtomicBool::new(false),
            self_ref,
            disposed: AtomicBool::new(false),
            start_lock: Mutex::new(()),
        });
        *runner.self_ref.lock() = Some(Arc::downgrade(&runner));
        // 参考版的 WorkflowWatch 自带 1s 轮询：workflow 的 run 记录在 omp 没有帧的时候也会变，
        // 只靠 TSP 文档变化触发 sync_workflows 会把 TaskState.workflows 卡在最后一帧。
        {
            let weak = Arc::downgrade(&runner);
            if let Err(error) = std::thread::Builder::new()
                .name("workflow-watch".to_string())
                .spawn(move || {
                    // 参考版 WorkflowWatch 构造时先 poll 一次（`ready`）：恢复 / 重启的任务
                    // 不用等第一个 1s 才看到 run。
                    if let Some(runner) = weak.upgrade() {
                        if !runner.disposed.load(Ordering::SeqCst) {
                            runner.sync_workflows();
                        }
                    }
                    loop {
                        std::thread::sleep(Duration::from_secs(1));
                        let Some(runner) = weak.upgrade() else {
                            break;
                        };
                        if runner.disposed.load(Ordering::SeqCst) {
                            break;
                        }
                        runner.sync_workflows();
                        runner.maybe_schedule_deferred_flush();
                    }
                })
            {
                log::warn!("starting the workflow watcher failed: {error}");
            }
        }
        runner
    }

    pub fn record(&self) -> TaskRecord {
        self.record.lock().clone()
    }

    /// 用主进程刚持久化的任务记录替换内存副本并发布状态（任务池改任务级设置时用）。
    pub fn apply_record(&self, record: TaskRecord) {
        *self.record.lock() = record;
        self.publish();
    }

    pub fn pr_number(&self) -> Option<i64> {
        *self.pr_number.lock()
    }

    pub fn status(&self) -> String {
        self.machine.lock().status.clone()
    }

    pub fn has_process(&self) -> bool {
        self.session.lock().is_some()
    }

    /// 有进程，或正在起：对账、删会话按它判断，不漏掉启动中的任务。
    pub fn has_process_or_starting(&self) -> bool {
        self.has_process() || self.starting.load(Ordering::SeqCst)
    }

    /// 上次发布出去的 TaskState.latestActiveAt：池按它做快照 LRU。
    pub fn last_active_at(&self) -> i64 {
        self.last_active.load(Ordering::SeqCst)
    }

    pub fn has_snapshot(&self) -> bool {
        self.session.lock().is_none() && self.final_snapshot.lock().is_some()
    }

    pub fn release_snapshot(&self) {
        if self.session.lock().is_none() {
            *self.final_snapshot.lock() = None;
        }
    }

    pub fn working(&self) -> bool {
        self.machine.lock().working
    }

    /// OSC 7 的目录等于任务默认根（项目 / worktree）时不是覆盖：存 null，回到默认根。
    fn cwd_override_for(incoming: &str, default: &str) -> Option<String> {
        if crate::tasks::pool::path_key_of(incoming) == crate::tasks::pool::path_key_of(default) {
            None
        } else {
            Some(incoming.to_string())
        }
    }

    pub fn cwd(&self) -> String {
        let record = self.record.lock();
        record
            .cwd
            .clone()
            .or_else(|| record.worktree_path.clone())
            .unwrap_or_else(|| self.project.path.clone())
    }

    /// 当前会话文件（omp 报的优先，其次任务记录）。
    pub fn current_session_file(&self) -> Option<String> {
        if let Some(file) = self.pending_session_file.lock().clone() {
            return file;
        }
        self.record.lock().session_file.clone()
    }

    /// 子代理记录可能落在当前会话旁，也可能落在回溯前的会话、或 fork 的父会话旁。
    pub fn candidate_session_files(&self) -> Vec<String> {
        let current = self.current_session_file();
        let record = self.record.lock();
        candidate_session_files(&*record, current.as_deref())
    }

    pub fn restartable(&self) -> bool {
        let status = self.status();
        if status == "stopped" || status == "error" {
            return true;
        }
        let machine = self.machine.lock();
        if status != "idle" || !machine.dialogs.is_empty() {
            return false;
        }
        drop(machine);
        let workflows_running = self.workflows.lock().iter().any(|run| {
            run.get("owned").and_then(Value::as_bool) != Some(false)
                && run
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|status| status == "running" || status == "pending")
        });
        !self.running_work.load(Ordering::SeqCst)
            && !self.revival.active()
            && !btw_running(&self.btw_records.lock())
            && !workflows_running
            // 参考版条件末尾还有 `session !== null`；这里用 has_process() 表达。
            && self.has_process()
    }

    pub fn state_json(&self) -> Value {
        let record = self.record.lock().clone();
        let machine = self.machine.lock().clone();
        let nodes = self.last_nodes.lock().clone();
        let working = machine.working;
        let composer = self.composer.lock().clone();
        let catalog = self.model_catalog_for_display();
        let chosen = self.chosen_key.lock().clone();
        let session_model = self.session_model.lock().clone();
        // 输入框卡片上没有模型时，模型的档位/思考强度都不显示，退回任务记录里的值（再退回新任务默认值）。
        let composer_model = composer.as_ref().and_then(|info| {
            info.model_name.as_ref()?;
            resolve_model(
                &record,
                Some(info),
                &catalog,
                chosen.as_ref(),
                session_model.as_ref(),
            )
        });
        let record_model = resolve_model(&record, None, &catalog, None, None);
        let new_default = self.new_task_default.lock().clone();
        let model = composer_model.clone().or(record_model).or_else(|| {
            new_default
                .as_ref()
                .and_then(|default| default.model.clone())
        });
        // 运行中用户选了新档位但 omp 还在流式生成：界面 / 任务记录先按新档位显示，后台等 omp 可交互再补齐实际值。
        let pending_thinking = self.pending_thinking_level.lock().clone();
        let thinking_level = if let Some(level) = pending_thinking {
            json!(level)
        } else {
            match &composer_model {
                Some(_) => composer
                    .as_ref()
                    .and_then(|info| info.effort.as_deref())
                    .and_then(|effort| to_task_thinking_level(Some(effort)))
                    .map(|level| json!(level))
                    .unwrap_or(Value::Null),
                None => record
                    .thinking_level
                    .clone()
                    .map(Value::String)
                    .or_else(|| {
                        new_default
                            .as_ref()
                            .and_then(|default| default.thinking_level.clone())
                            .map(Value::String)
                    })
                    .unwrap_or(Value::Null),
            }
        };
        let thinking_levels = match (&composer_model, model.as_ref()) {
            (Some(_), Some(model)) => self.thinking_levels_for(model),
            _ => Value::Null,
        };
        let model_window = model
            .as_ref()
            .and_then(|model| model.get("contextWindow"))
            .and_then(Value::as_u64);
        let context_usage = crate::tsp::composer::context_usage(
            composer.as_ref().and_then(|info| info.context.as_ref()),
            model_window,
        );
        // 费用、子代理费用、额度是 omp 输入框卡片上的值；token 分项和请求数从会话文件补（参考版 tsp-composer-observer 的
        // `#sessionUsageFor`）。会话文件还没读到（或读失败）时 token 是 0，`requests`/`wholeTokens` 不带。
        let totals = self.session_totals.lock().clone();
        let session_usage = composer.as_ref().and_then(|info| {
            let cost = info.cost?;
            let tokens = totals.as_ref().map_or_else(
                || json!({ "input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0 }),
                |totals| {
                    json!({
                        "input": totals.input,
                        "output": totals.output,
                        "cacheRead": totals.cache_read,
                        "cacheWrite": totals.cache_write,
                        "total": totals.total,
                    })
                },
            );
            let mut usage = json!({
                "tokens": tokens,
                "cost": cost,
                "subagentCost": info.subagent_cost.unwrap_or(0.0),
                "premiumRequests": 0,
            });
            if let Some(totals) = &totals {
                usage["requests"] = json!(totals.requests);
                usage["wholeTokens"] = json!(totals.whole_tokens);
            }
            if let Some(credits) = &info.ai_credits {
                usage["aiCredits"] = json!({ "credits": credits.credits, "partial": credits.partial });
            }
            Some(usage)
        });
        let fast = composer.as_ref().map(|info| info.fast).unwrap_or(false);
        let facts = self.composer_facts.lock().clone();
        let fallback = self
            .fallback_model
            .lock()
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null);
        let pins: serde_json::Map<String, Value> = self
            .credential_pins
            .lock()
            .iter()
            .map(|(provider, hash)| (provider.clone(), Value::String(hash.clone())))
            .collect();
        json!({
            "id": record.id,
            "projectId": record.project_id,
            "title": record.title,
            "status": machine.status,
            "unread": machine.unread,
            "lastTurn": machine.last_turn,
            "error": machine.error,
            "createdAt": record.created_at,
            "updatedAt": self.last_active.load(Ordering::SeqCst),
            "model": model.unwrap_or(Value::Null),
            "modelSwitching": self.model_switching.load(Ordering::SeqCst),
            "thinkingLevel": thinking_level,
            "thinkingLevels": thinking_levels,
            "contextUsage": context_usage.unwrap_or(Value::Null),
            "sessionUsage": session_usage.unwrap_or(Value::Null),
            "dialogs": machine.dialogs,
            "todoPhases": self.todo_phases.lock().clone(),
            "cwd": self.cwd(),
            "sessionFile": self.current_session_file(),
            "worktreeBranch": record.worktree_branch,
            "runStartedAt": if working { json!(self.run_started_at.load(Ordering::SeqCst)) } else { Value::Null },
            "fastMode": { "enabled": fast, "active": fast },
            "slowMode": { "supported": true, "enabled": self.slow_enabled.load(Ordering::SeqCst), "scope": Value::Null },
            "goal": self.goal.lock().clone(),
            "sessionToggles": self.session_toggles.lock().clone(),
            "workspaceDirs": self.workspace_dirs.lock().clone(),
            "restartable": self.restartable(),
            "loaderText": nodes.loader,
            "prNumber": self.pr_number.lock().map(Value::from).unwrap_or(Value::Null),
            "autoCompactThreshold": record.auto_compact_threshold,
            "contextCompaction": facts.compaction.clone(),
            "composerMode": facts
                .mode
                .as_ref()
                .filter(|mode| mode.get("kind").and_then(Value::as_str) != Some("goal"))
                .cloned()
                .unwrap_or(Value::Null),
            "extStatuses": facts.ext_statuses.clone(),
            "fallbackModel": fallback,
            "credentialPins": Value::Object(pins),
            "revivedSubagents": self.revival.running_json(),
            "agentStartedAt": self.agent_started_at.lock().clone(),
            "workflows": self.workflows.lock().clone(),
            "deferredPrompts": self.deferred_prompt_views(),
        })
    }

    pub fn clear_deferred_prompts(&self) {
        let had = {
            let mut prompts = self.deferred_prompts.lock();
            let had = !prompts.is_empty();
            prompts.clear();
            *self.deferred_pending_turn.lock() = None;
            self.paused_deferred.store(false, Ordering::SeqCst);
            had
        };
        if had {
            self.publish();
        }
    }

    fn deferred_prompt_views(&self) -> Vec<Value> {
        self.deferred_prompts
            .lock()
            .iter()
            .map(|prompt| {
                json!({
                    "id": prompt.id,
                    "text": prompt.text,
                    "imageCount": prompt.images.len(),
                    "createdAt": prompt.created_at,
                    "model": prompt.model.as_ref().map(|model| json!({
                        "provider": model.provider,
                        "modelId": model.model_id,
                        "name": model.name,
                    })),
                    "thinkingLevel": prompt.thinking_level,
                })
            })
            .collect()
    }

    fn has_running_workflows(&self) -> bool {
        self.workflows.lock().iter().any(|run| {
            run.get("owned").and_then(Value::as_bool) != Some(false)
                && run
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|status| status == "running" || status == "pending")
        })
    }

    pub fn publish(&self) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let state = self.state_json();
        *self.published_loader.lock() = state
            .get("loaderText")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.published_restartable.store(
            state
                .get("restartable")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            Ordering::SeqCst,
        );
        self.host.on_state(state);
    }

    /// 后台作业、子代理、旁路提问、workflow 的起止不经过状态机：变了才补发。
    fn sync_restartable(&self) {
        if self.restartable() != self.published_restartable.load(Ordering::SeqCst) {
            self.publish();
        }
    }

    /// 认模型用的目录：活的目录优先，还没读到时用启动缓存里上次的（参考版 `#resolveModel` 的 knownModels 回退）。
    fn model_catalog_for_display(&self) -> Vec<Value> {
        let live = self.catalog.lock().clone();
        if !live.is_empty() {
            return live;
        }
        self.host.known_models()
    }

    fn resolve_current_model(
        &self,
        record: &TaskRecord,
        composer: Option<&ComposerInfo>,
    ) -> Option<Value> {
        let catalog = self.model_catalog_for_display();
        let chosen = self.chosen_key.lock().clone();
        let session_model = self.session_model.lock().clone();
        resolve_model(
            record,
            composer,
            &catalog,
            chosen.as_ref(),
            session_model.as_ref(),
        )
    }

    /// 当前模型的档位列表：切思考强度转满一圈看到的优先，其次目录里报的 efforts。
    fn thinking_levels_for(&self, model: &Value) -> Value {
        let observed = model_key(model).and_then(|(provider, model_id)| {
            self.observed_levels
                .lock()
                .get(&format!("{provider}/{model_id}"))
                .cloned()
        });
        match observed {
            Some(levels) => Value::Array(levels.into_iter().map(Value::String).collect()),
            None => thinking_levels_of(model),
        }
    }

    /// 切思考强度转满一圈看到的档位：记成当前模型的档位并重算（变了会发布）。
    fn set_observed_levels(&self, levels: Vec<String>) {
        let record = self.record.lock().clone();
        let composer = self.composer.lock().clone();
        let Some(model) = self.resolve_current_model(&record, composer.as_ref()) else {
            return;
        };
        let Some((provider, model_id)) = model_key(&model) else {
            return;
        };
        self.observed_levels
            .lock()
            .insert(format!("{provider}/{model_id}"), levels);
        self.publish();
    }

    /// 按当前文档重读输入框卡片（命令改完 omp 的控件之后）；卡片不在的帧沿用上次的值。
    fn sync_composer(&self) {
        let Some(session) = self.session.lock().clone() else {
            return;
        };
        let Ok(next) = session.probe(crate::tsp::composer::derive_composer_info) else {
            return;
        };
        let changed = {
            let mut composer = self.composer.lock();
            let merged = merge_composer_info(composer.as_ref(), next);
            if *composer != merged {
                *composer = merged;
                true
            } else {
                false
            }
        };
        if changed {
            self.publish();
        }
    }

    pub fn mark_read(&self) {
        let next = {
            let mut machine = self.machine.lock();
            let next = transition(&machine, MachineInput::MarkRead);
            let changed = next.status != machine.status
                || next.unread != machine.unread
                || next.last_turn != machine.last_turn;
            *machine = next.clone();
            changed.then_some(next)
        };
        if next.is_some() {
            self.publish();
        }
    }

    fn apply(&self, input: MachineInput) -> bool {
        let mut machine = self.machine.lock();
        let previous = machine.clone();
        let next = transition(&machine, input);
        let changed = next.status != previous.status
            || next.working != previous.working
            || next.unread != previous.unread
            || next.dialogs.len() != previous.dialogs.len()
            || next.last_turn != previous.last_turn
            || next.error != previous.error;
        *machine = next;
        changed
    }

    // ───── 生命周期 ─────

    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        let _guard = self.start_lock.lock();
        if self.disposed.load(Ordering::SeqCst) {
            return Err("task was removed".into());
        }
        if self.session.lock().is_some() {
            return Ok(());
        }
        if let Err(error) = self.host.assert_can_start() {
            return Err(error);
        }
        // close() 可能在等启动闸门 / 握手时发生；用代次把这次启动作废，不能关完标签再拉起进程。
        let closed_at = self.closed_at.load(Ordering::SeqCst);
        self.starting.store(true, Ordering::SeqCst);
        let result = self.start_locked(closed_at);
        self.starting.store(false, Ordering::SeqCst);
        result
    }

    fn start_cancelled(&self, closed_at: u64) -> bool {
        self.closed_at.load(Ordering::SeqCst) != closed_at
    }

    fn start_locked(self: &Arc<Self>, closed_at: u64) -> Result<(), String> {
        self.apply(MachineInput::Start);
        self.publish();

        let mut record = self.record.lock().clone();
        if record
            .worktree_path
            .as_deref()
            .is_some_and(|path| !Path::new(path).is_dir())
        {
            let message = "the task's worktree no longer exists".to_string();
            self.apply(MachineInput::StartFailed(task_error(
                "worktree_missing",
                &message,
            )));
            self.publish();
            return Err(message);
        }
        if let Some(file) = record.session_file.as_deref() {
            if session_file_missing(file) {
                let message = "the task's session file no longer exists".to_string();
                self.apply(MachineInput::StartFailed(task_error(
                    "session_missing",
                    &message,
                )));
                self.publish();
                return Err(message);
            }
            if self.host.session_in_use(file).unwrap_or(false) {
                let message = "the task's session is held by another omp process".to_string();
                self.apply(MachineInput::StartFailed(task_error(
                    "session_in_use",
                    &message,
                )));
                self.publish();
                return Err(message);
            }
        }
        if record
            .cwd
            .as_deref()
            .is_some_and(|path| !Path::new(path).is_dir())
        {
            log::warn!(
                "task {} working directory no longer exists, falling back to the default",
                self.id
            );
            if let Ok(next) = self.host.persist(&self.id, json!({ "cwd": null })) {
                record = next;
                *self.record.lock() = record.clone();
            }
        }
        // 模型目录 / 新任务默认值（都要起 `omp` 子命令）放后台并发读，不能挡住任务进程启动：
        // 有的机器上 `omp models --json` 很慢甚至卡住，之前新开每个会话都停在"启动中"。
        // 读到后补进状态并发布；任务本身按记录里的模型（没有就由 omp 自选）先启动。
        let need_catalog = self.catalog.lock().is_empty();
        let need_defaults = record.model.is_none();
        if need_catalog || need_defaults {
            let weak = Arc::downgrade(self);
            let host = Arc::clone(&self.host);
            let project = self.project.clone();
            std::thread::spawn(move || {
                let catalog = if need_catalog {
                    host.model_catalog(false)
                } else {
                    Vec::new()
                };
                let defaults = if need_defaults {
                    host.new_task_defaults(&project)
                } else {
                    None
                };
                let Some(runner) = weak.upgrade() else {
                    return;
                };
                // 任务在后台读取期间被关掉 / 换了一轮启动：不要把旧结果写回新状态。
                if runner.closed_at.load(Ordering::SeqCst) != closed_at {
                    return;
                }
                let mut changed = false;
                if !catalog.is_empty() {
                    *runner.catalog.lock() = catalog;
                    changed = true;
                }
                if let Some(defaults) = defaults {
                    let catalog = runner.catalog.lock().clone();
                    let (model, thinking_level) = resolve_new_task_defaults(&defaults, &catalog);
                    *runner.new_task_default.lock() = Some(NewTaskDefaultResolved {
                        model,
                        thinking_level,
                    });
                    changed = true;
                }
                if changed {
                    runner.publish();
                }
            });
        }
        // omp 的启动默认值（goal 自动推进、首次引导）要在任务进程用到它之前写完。
        self.host.await_startup_defaults(Duration::from_secs(15));
        if self.start_cancelled(closed_at) {
            return Err("the task was closed while starting".into());
        }
        let launch = match self.host.build_launch(&record, &self.project) {
            Ok(launch) => launch,
            Err(message) => {
                let kind = if message.contains("omp was not found") || message.contains("no omp") {
                    "omp_unavailable"
                } else {
                    "spawn_failed"
                };
                self.apply(MachineInput::StartFailed(task_error(kind, &message)));
                self.publish();
                return Err(message);
            }
        };

        // 新进程的 7501 从头累积；握手前就可能到（omp 一启动就发 `state=idle`），所以在起进程之前清。
        *self.composer_facts.lock() = crate::tsp::facts::ComposerFacts::default();
        self.todo_phases.lock().clear();
        *self.workflow_read_at.lock() = None;
        *self.last_nodes.lock() = TspStatusInfo::default();
        *self.signal.lock() = RunSignal::default();
        self.running_work.store(false, Ordering::SeqCst);
        *self.agent_started_at.lock() = json!({});
        self.revival.reset();
        self.reset_btw();
        let (dark, reduce_motion) = self.host.appearance();
        // 进程代数：旧进程的批次 / 退出回调不能改到新进程的状态（restart、关闭后立刻重开）。
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let weak: Weak<Self> = Arc::downgrade(self);
        let callbacks = TspSessionCallbacks {
            on_batch: {
                let weak = weak.clone();
                Box::new(move |batch| {
                    if let Some(runner) = weak.upgrade() {
                        if runner.generation.load(Ordering::SeqCst) != generation {
                            return;
                        }
                        runner.handle_batch(batch);
                    }
                })
            },
            on_exit: {
                let weak = weak.clone();
                Box::new(move |exit| {
                    if let Some(runner) = weak.upgrade() {
                        if runner.generation.load(Ordering::SeqCst) != generation {
                            return;
                        }
                        runner.handle_exit(exit);
                    }
                })
            },
            on_change: {
                let weak = weak.clone();
                Box::new(move |doc, _message, _result| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_change(doc);
                    }
                })
            },
            on_session_file: {
                let weak = weak.clone();
                Box::new(move |file| {
                    if let Some(runner) = weak.upgrade() {
                        *runner.pending_session_file.lock() = Some(file);
                        runner.persist_session_file();
                    }
                })
            },
            on_title: {
                let weak = weak.clone();
                Box::new(move |title| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_title(title);
                    }
                })
            },
            on_cwd: {
                let weak = weak.clone();
                Box::new(move |cwd| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_cwd(cwd);
                    }
                })
            },
            on_run_status: {
                let weak = weak.clone();
                Box::new(move |status| {
                    if let Some(runner) = weak.upgrade() {
                        runner.handle_run_status(status);
                    }
                })
            },
        };

        let options = TspSessionOptions {
            launch,
            cols: INITIAL_COLS,
            rows: 40,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            appearance: crate::tsp::session::Appearance {
                dark,
                reduce_motion,
            },
            callbacks,
        };

        if self.start_cancelled(closed_at) {
            return Err("the task was closed while starting".into());
        }
        let session = match TspSession::start(options) {
            Ok(session) => session,
            Err(message) => {
                self.apply(MachineInput::StartFailed(task_error(
                    "spawn_failed",
                    &message,
                )));
                self.publish();
                return Err(message);
            }
        };

        // 先记下会话（退出回调据此处理），再等握手。
        if self.disposed.load(Ordering::SeqCst) || self.start_cancelled(closed_at) {
            // close()/dispose() 在起进程期间跑过：它拿不到这个刚建好的会话，这里自己收掉。
            session.close(Duration::from_secs(5));
            return Err("the task was closed while starting".into());
        }
        *self.final_snapshot.lock() = None;
        *self.session.lock() = Some(session.clone());
        if let Err(message) = session.ready() {
            let exit = session.exit_info();
            let kind = if exit.is_some() {
                "exited"
            } else {
                "handshake_failed"
            };
            let text = exit
                .as_ref()
                .map(|exit| exit.text_tail.clone())
                .filter(|text| !text.trim().is_empty())
                .map(|text| format!("\n{}", text.trim()))
                .unwrap_or_default();
            let current = self.session.lock().take();
            if let Some(current) = current {
                current.close(Duration::from_secs(5));
            }
            self.apply(MachineInput::StartFailed(task_error(
                kind,
                format!("{message}{text}"),
            )));
            self.publish();
            return Err(message);
        }

        // 握手期间 close() 可能已经收掉了会话、把状态落到 stopped；别再发布 idle。
        if self.start_cancelled(closed_at) {
            let current = self.session.lock().take();
            if let Some(current) = current {
                current.close(Duration::from_secs(5));
            }
            return Err("the task was closed while starting".into());
        }
        // `/slow`、刚选的模型是会话（进程）级的：新进程从记录里的模型和"关"开始。
        *self.chosen_key.lock() = None;
        self.slow_enabled.store(false, Ordering::SeqCst);
        *self.session_toggles.lock() = json!({
            "skillful": Value::Null,
            "extendedContext": Value::Null,
            "computer": Value::Null,
            "advisor": Value::Null,
            "browser": Value::Null,
            "prewalk": Value::Null,
        });
        self.seen_replies.lock().clear();
        *self.goal_fact.lock() = None;
        *self.goal_record.lock() = None;
        *self.goal.lock() = None;
        *self.goal_fallback.lock() = String::new();
        self.goal_completion.reset();
        self.apply(MachineInput::Ready);
        self.publish();
        self.persist_session_file();
        // omp 在回复 hello 之前就可能已经发了第一批帧：握手前的变化没有进状态机；按当前文档补一次。
        if let Ok(Some(doc)) = session.probe(|doc| Some(doc.clone())) {
            self.handle_change(&doc);
        }
        Ok(())
    }

    pub fn close(&self) {
        // 额外工作目录属于这一代进程：正常关闭也要清，不能只等 handle_exit。
        self.workspace_dirs.lock().clear();
        // 作废尚未落地的启动：关标签 / dispose 之后，正在等闸门或握手的 start 不能再起进程。
        self.closed_at.fetch_add(1, Ordering::SeqCst);
        // 作废这个进程的批次和退出回调：close 自己会把状态落到 stopped；旧退出回调只会在新进程上捣乱。
        self.generation.fetch_add(1, Ordering::SeqCst);
        // 启动进行中（omp 启动默认值闸门、握手）时不能无限等 start_lock：退出和关标签要在几秒内完成。
        // 拿不到就跳过最终快照；dispose 已先置 disposed，启动线程会把刚建好的会话自己收掉。
        match self.start_lock.try_lock_for(Duration::from_secs(3)) {
            Some(_guard) => {
                self.capture_final();
                if let Some(snapshot) = self.final_snapshot.lock().as_ref() {
                    self.seq_base.store(snapshot.seq + 1, Ordering::SeqCst);
                }
            }
            None => log::warn!(
                "task {} is still starting; closing without the final snapshot",
                self.id
            ),
        }
        self.deferred_prompts.lock().clear();
        *self.deferred_pending_turn.lock() = None;
        let session = self.session.lock().take();
        if let Some(session) = session {
            session.close(Duration::from_secs(5));
        }
        if self.status() != "error" {
            self.apply(MachineInput::Stopped);
        }
        self.publish();
    }

    pub fn dispose(&self) {
        self.disposed.store(true, Ordering::SeqCst);
        self.close();
        self.revival.reset();
        *self.held_session_file.lock() = None;
        // 不删 staged images：omp 19.6 的会话文件用 `<IMG path>` 引用这里的绝对路径，
        // 退出应用 / 关标签后历史图片还要能打开；任务删除时才由任务池清理。
    }

    pub fn restart(self: &Arc<Self>) -> Result<(), String> {
        if !self.restartable() {
            return Err("the task is busy; restart it when it is idle".into());
        }
        self.close();
        self.start()
    }

    fn capture_final(&self) {
        let session = self.session.lock().clone();
        let Some(session) = session else {
            return;
        };
        // 退出边界会话线程已经把最后一帧交进来了：直接收。绝不能在退出回调里再向它发命令——会话线程就是回调自己，只会等满超时。
        if let Some(delivery) = session.take_final() {
            *self.final_snapshot.lock() = Some(FinalSnapshot {
                seq: self.seq_base.load(Ordering::SeqCst) + delivery.seq,
                document: delivery.document,
                blobs: delivery.blobs,
            });
            return;
        }
        let Ok((seq, document)) = session.snapshot() else {
            return;
        };
        let mut blobs = HashMap::new();
        for id in &document.blob_ids {
            if let Some(value) = session.blob(id.clone()) {
                if let (Some(mime), Some(data)) = (
                    value.get("mime").and_then(Value::as_str),
                    value.get("data").and_then(Value::as_str),
                ) {
                    blobs.insert(
                        id.clone(),
                        DocBlob {
                            mime: Some(mime.to_string()),
                            data: data.to_string(),
                        },
                    );
                }
            }
        }
        *self.final_snapshot.lock() = Some(FinalSnapshot {
            seq: self.seq_base.load(Ordering::SeqCst) + seq,
            document,
            blobs,
        });
    }

    // ───── 会话回调 ─────

    fn handle_batch(&self, batch: TspSessionBatch) {
        if self.disposed.load(Ordering::SeqCst) {
            return;
        }
        let first_seq = self.seq_base.load(Ordering::SeqCst) + batch.first_seq;
        let outgoing = {
            let mut hold = self.queue_batch_hold.lock();
            if !hold.active {
                Some((first_seq, batch.messages))
            } else {
                if hold.first_seq.is_none() {
                    hold.first_seq = Some(first_seq);
                }
                hold.messages.extend(batch.messages);
                if hold.reached {
                    let first = hold.first_seq.take().unwrap_or(first_seq);
                    let messages = std::mem::take(&mut hold.messages);
                    hold.reset();
                    Some((first, messages))
                } else {
                    None
                }
            }
        };
        if let Some((first_seq, messages)) = outgoing {
            self.host.on_batch(json!({
                "taskId": self.id,
                "firstSeq": first_seq,
                "messages": messages,
            }));
        }
    }

    fn flush_queue_hold(&self) {
        let outgoing = {
            let mut hold = self.queue_batch_hold.lock();
            if !hold.active {
                None
            } else {
                let first = hold.first_seq.take();
                let messages = std::mem::take(&mut hold.messages);
                hold.reset();
                first
                    .filter(|_| !messages.is_empty())
                    .map(|first| (first, messages))
            }
        };
        if let Some((first_seq, messages)) = outgoing {
            self.host.on_batch(json!({
                "taskId": self.id,
                "firstSeq": first_seq,
                "messages": messages,
            }));
        }
    }

    fn sync_workflows(self: &Arc<Self>) {
        let now = Instant::now();
        {
            let mut last = self.workflow_read_at.lock();
            if last.is_some_and(|last| now.duration_since(last) < Duration::from_secs(1)) {
                return;
            }
            *last = Some(now);
        }
        let file = self.current_session_file();
        let runs = self.host.workflow_runs(&self.cwd(), file.as_deref());
        let changed = {
            let mut stored = self.workflows.lock();
            if *stored == runs {
                false
            } else {
                *stored = runs;
                true
            }
        };
        if changed {
            self.publish();
        }
        // 必须先放掉 workflows 锁：reconcile_workflow_adoptions 里的 restartable() 也要读它。
        self.reconcile_workflow_adoptions();
    }

    /// 把自己名下已消失旧 owner 的活动 workflow run 接管过来（通过插件的 `/workflows adopt`）。
    fn reconcile_workflow_adoptions(self: &Arc<Self>) {
        if !self.has_process() || self.disposed.load(Ordering::SeqCst) || !self.restartable() {
            return;
        }
        let pending = self.host.pending_workflow_adoptions(&self.id);
        if pending.is_empty() {
            return;
        }
        let mut due = Vec::new();
        {
            let mut attempts = self.workflow_adopt_attempts.lock();
            let now = Instant::now();
            for item in pending {
                let key = format!("{}:{}", item.0, item.1);
                if attempts
                    .get(&key)
                    .is_some_and(|at| now.duration_since(*at) < Duration::from_secs(8))
                {
                    continue;
                }
                attempts.insert(key, now);
                due.push(item);
            }
        }
        if due.is_empty() {
            return;
        }
        let runner = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("workflow-adopt".to_string())
            .spawn(move || {
                for (run_id, owner) in due {
                    if runner.disposed.load(Ordering::SeqCst) {
                        break;
                    }
                    match runner.adopt_workflow(&run_id, &owner) {
                        Ok(()) => log::info!(
                            "task {} adopted workflow run {run_id} from session {owner}",
                            runner.id
                        ),
                        Err(error) => log::warn!(
                            "task {} adopting workflow run {run_id} from session {owner} failed: {error}",
                            runner.id
                        ),
                    }
                }
            });
        if let Err(error) = spawned {
            log::warn!("starting workflow adoption worker failed: {error}");
        }
    }

    /// 回溯换会话文件后，把旧会话名下的活动 workflow run 交给当前进程。
    fn schedule_adopt_workflows(self: &Arc<Self>, owner_ids: Vec<String>) {
        if owner_ids.is_empty() {
            return;
        }
        let weak = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("workflow-adopt".to_string())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                let Some(runner) = weak.upgrade() else {
                    return;
                };
                if runner.disposed.load(Ordering::SeqCst) {
                    return;
                }
                let runs = runner.host.active_workflow_runs(&runner.cwd(), &owner_ids);
                for (run_id, owner) in runs {
                    if runner.disposed.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Err(error) = runner.adopt_workflow(&run_id, &owner) {
                        log::warn!(
                            "task {} adopting workflow run {run_id} after rewind failed: {error}",
                            runner.id
                        );
                    }
                }
            });
        if let Err(error) = spawned {
            log::warn!("starting workflow adoption worker failed: {error}");
        }
    }

    fn handle_change(self: &Arc<Self>, doc: &TspDocument) {
        self.queue_batch_hold
            .lock()
            .observe_len(queue_items(doc).len());
        let nodes = derive_task_status(doc);
        *self.last_nodes.lock() = nodes.clone();
        self.running_work
            .store(has_running_work(doc), Ordering::SeqCst);
        self.persist_session_file();
        self.refresh_session_meta();

        let facts = crate::tsp::facts::composer_facts(doc);
        let mut facts_changed = false;
        if facts.composer {
            let mut stored = self.composer_facts.lock();
            let mut next = facts;
            if !next.context {
                // 部分帧里卡片在、上下文 meter 不在：沿用上一次的 auto-compact 信息（TS 返回 undefined 保留）。
                next.compaction = stored.compaction.clone();
            }
            next.context = true;
            if *stored != next {
                *stored = next;
                facts_changed = true;
            }
        }
        let todo_phases = crate::tsp::facts::todo_phases(doc);
        let todo_changed = {
            let mut stored = self.todo_phases.lock();
            if *stored != todo_phases {
                *stored = todo_phases;
                true
            } else {
                false
            }
        };
        self.sync_status(&nodes);
        let next = crate::tsp::composer::derive_composer_info(doc);
        let composer_changed = {
            let mut composer = self.composer.lock();
            let merged = merge_composer_info(composer.as_ref(), next);
            if *composer != merged {
                *composer = merged;
                true
            } else {
                false
            }
        };
        if facts_changed || todo_changed || composer_changed {
            self.publish();
        }
        // omp 自己的 effort 已经到目标（切档成功、模型切换重设等）：撤掉暂存；否则在可交互时机补切。
        let pending_thinking = self.pending_thinking_level.lock().clone();
        if let Some(target) = pending_thinking {
            let actual = self
                .composer
                .lock()
                .as_ref()
                .and_then(|info| info.effort.clone());
            if actual.as_deref() == Some(target.as_str()) {
                *self.pending_thinking_level.lock() = None;
            } else {
                self.schedule_pending_thinking();
            }
        }
        // 一轮结束 / 换模型时卡片上的费用、上下文和模型名会变：马上重读会话文件里的 token 分项和当前模型。
        if composer_changed {
            self.refresh_session_meta_now();
        }
        self.sync_session_toggles(doc);
        self.sync_btw(doc);
        self.sync_goal(doc);
        self.sync_agent_starts(doc);
        let done = crate::tsp::agent_hub::done_agent_names(doc);
        self.revival.sync(&self.candidate_session_files(), &done);
        self.sync_restartable();
        self.prune_queued_follow_up_images(doc);
        self.sync_editor_prefill(doc);
        self.sync_workflows();
        self.maybe_schedule_deferred_flush();
    }

    fn sync_agent_starts(&self, doc: &TspDocument) {
        let active = crate::tsp::agent_hub::active_agent_names(doc);
        let previous = self.agent_started_at.lock().clone();
        if let Some(next) = crate::tsp::agent_hub::track_agent_starts(&previous, &active, now_ms())
        {
            *self.agent_started_at.lock() = next;
            self.publish();
        }
    }

    /// 输入框卡片的目标事实变化时，重读会话文件尾部，合成 TaskState.goal；卡片不在时沿用上次。
    fn sync_goal(&self, doc: &crate::tsp::document::TspDocument) {
        use crate::tsp::goal::{derive_goal_fact, read_goal_session, task_goal_from_fact};
        let Some(fact) = derive_goal_fact(doc) else {
            return;
        };
        let previous = self.goal_fact.lock().clone();
        if previous == fact {
            return;
        }
        *self.goal_fact.lock() = fact.clone();
        let session = fact
            .as_ref()
            .and_then(|_| self.current_session_file())
            .and_then(|file| read_goal_session(&file));
        // `/goal` 清掉 / 完成 / 放弃的记录不能拿来填目标文字和时长。
        let record = session
            .as_ref()
            .and_then(|state| state.live_record().cloned());
        let goal = fact
            .as_ref()
            .map(|fact| task_goal_from_fact(fact, record.as_ref(), &self.goal_fallback.lock()));
        *self.goal_record.lock() = record;
        *self.goal.lock() = goal;
        self.publish();
        // 事实行从有到无：omp 在完成目标时先写 complete 记录、事实行随后消失；隔一会儿再读，确认是完成而不是暂停/丢弃。
        if previous.is_some() && fact.is_none() {
            if let Some(file) = self.current_session_file() {
                let tracker = Arc::clone(&self.goal_completion);
                let host = Arc::clone(&self.host);
                let id = self.id.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(GOAL_COMPLETE_SETTLE_MS));
                    if tracker.check(&file).is_some() {
                        host.on_notice(json!({ "taskId": id, "kind": "goal_complete" }));
                    }
                });
            }
        }
    }

    fn sync_session_toggles(&self, doc: &crate::tsp::document::TspDocument) {
        use crate::tsp::toggles::{parse_toggle_toast, ToggleObservation};
        // omp 新的回话（18.x 的 toast、19.x 的 notice 行，shared/tsp/command-reply.ts 的 Rust 版）：
        // 认得出的开关状态合进 `#toggles`（包括用户自己在输入框里敲的 `/skillful` 等）；变了才发布。
        let replies = command_replies(doc);
        let fresh: Vec<String> = {
            let mut seen = self.seen_replies.lock();
            let mut keys = HashSet::new();
            let mut fresh = Vec::new();
            for reply in replies {
                keys.insert(reply.key.clone());
                if !seen.contains(&reply.key) {
                    fresh.push(reply.text);
                }
            }
            *seen = keys;
            fresh
        };
        if fresh.is_empty() {
            return;
        }
        let mut toggles = self.session_toggles.lock();
        let mut changed = false;
        for text in fresh {
            let Some(observation) = parse_toggle_toast(&text) else {
                continue;
            };
            let (name, value) = match observation {
                ToggleObservation::OnOff { name: "slow", on } => {
                    if self.slow_enabled.swap(on, Ordering::SeqCst) != on {
                        changed = true;
                    }
                    continue;
                }
                ToggleObservation::OnOff { name, on } => (name, Value::Bool(on)),
                ToggleObservation::Browser(mode) => ("browser", Value::String(mode)),
                ToggleObservation::Prewalk(message) => ("prewalk", Value::String(message)),
            };
            if name == "fast" {
                continue;
            }
            if let Some(slot) = toggles.get_mut(name) {
                if *slot != value {
                    *slot = value;
                    changed = true;
                }
            }
        }
        drop(toggles);
        if changed {
            self.publish();
        }
    }

    fn handle_run_status(&self, status: crate::tsp::run_status::RunStatusMessage) {
        {
            let mut signal = self.signal.lock();
            *signal = apply_run_status(&signal, &status);
        }
        let nodes = self.last_nodes.lock().clone();
        self.sync_status(&nodes);
    }

    fn sync_status(&self, nodes: &TspStatusInfo) {
        let mut machine = self.machine.lock().clone();
        if matches!(machine.status.as_str(), "starting" | "stopped" | "error") {
            return;
        }
        let mut signal = self.signal.lock().clone();
        signal = observe_gate(&signal, nodes.ask.is_some());
        let resolved = resolve_task_status(nodes, &signal);
        let mut changed = false;
        if resolved.working != machine.working {
            if resolved.working {
                signal = begin_run(&signal);
                self.run_started_at.store(now_ms(), Ordering::SeqCst);
                machine = transition(&machine, MachineInput::AgentStart);
            } else {
                let (status, error) =
                    turn_result(&signal, self.stop_requested.load(Ordering::SeqCst));
                self.stop_requested.store(false, Ordering::SeqCst);
                let ended_at = now_ms();
                self.touch(ended_at);
                machine = transition(
                    &machine,
                    MachineInput::PromptResult {
                        status,
                        error: error
                            .map(|message| json!({ "message": message, "retryable": false })),
                        at: ended_at,
                        foreground: self.host.is_foreground(&self.id),
                    },
                );
            }
            changed = true;
        }
        let open = machine
            .dialogs
            .iter()
            .find(|dialog| {
                dialog.get("id").and_then(Value::as_str).is_some_and(|id| {
                    id == TSP_ASK_DIALOG_ID
                        || id == TSP_APPROVAL_DIALOG_ID
                        || id == TSP_MODAL_DIALOG_ID
                })
            })
            .cloned();
        let waiting = resolved.waiting.clone();
        if let Some(waiting) = waiting {
            let id = match waiting.kind {
                WaitKind::Approval => TSP_APPROVAL_DIALOG_ID,
                WaitKind::Modal => TSP_MODAL_DIALOG_ID,
                WaitKind::Question => TSP_ASK_DIALOG_ID,
            };
            let stale = open
                .as_ref()
                .and_then(|dialog| dialog.get("id").and_then(Value::as_str))
                .filter(|open_id| *open_id != id)
                .map(str::to_owned);
            if let Some(stale) = stale {
                machine = transition(&machine, MachineInput::DialogClose(stale));
                changed = true;
            }
            let needs_open = open.as_ref().is_none_or(|dialog| {
                dialog.get("id").and_then(Value::as_str) != Some(id)
                    || dialog.get("title").and_then(Value::as_str) != Some(waiting.title.as_str())
            });
            if needs_open {
                machine = transition(
                    &machine,
                    MachineInput::DialogOpen(json!({
                        "id": id,
                        "kind": "confirm",
                        "title": waiting.title,
                        "message": "",
                        "receivedAt": now_ms(),
                    })),
                );
                changed = true;
            }
        } else if let Some(open) = open {
            if let Some(id) = open.get("id").and_then(Value::as_str) {
                machine = transition(&machine, MachineInput::DialogClose(id.to_string()));
                changed = true;
            }
        }
        *self.signal.lock() = signal;
        let previous = self.machine.lock().clone();
        if changed
            || previous.status != machine.status
            || previous.working != machine.working
            || previous.dialogs.len() != machine.dialogs.len()
        {
            *self.machine.lock() = machine;
            self.publish();
        } else if *self.published_loader.lock() != nodes.loader {
            // loader 的文字变了而状态机没动（上面没发布过）：补发一次。
            self.publish();
        }
    }

    fn handle_exit(&self, exit: TspSessionExit) {
        self.persist_session_file();
        self.capture_final();
        *self.session.lock() = None;
        if let Some(snapshot) = self.final_snapshot.lock().as_ref() {
            self.seq_base.store(snapshot.seq + 1, Ordering::SeqCst);
        }
        self.workspace_dirs.lock().clear();
        *self.composer_facts.lock() = crate::tsp::facts::ComposerFacts::default();
        self.todo_phases.lock().clear();
        *self.workflow_read_at.lock() = None;
        *self.last_nodes.lock() = TspStatusInfo::default();
        *self.signal.lock() = RunSignal::default();
        *self.pending_thinking_level.lock() = None;
        *self.pending_thinking_retry_at.lock() = None;
        self.stop_requested.store(false, Ordering::SeqCst);
        self.running_work.store(false, Ordering::SeqCst);
        *self.goal_fact.lock() = None;
        *self.goal_record.lock() = None;
        *self.goal.lock() = None;
        *self.goal_fallback.lock() = String::new();
        self.goal_completion.reset();
        self.revival.reset();
        *self.agent_started_at.lock() = json!({});
        self.reset_btw();
        if exit.closing {
            self.apply(MachineInput::Stopped);
            self.publish();
            return;
        }
        // 启动阶段的退出由 start 的失败路径处理（它会把状态设成 error）。
        if self.status() == "starting" {
            return;
        }
        let message = if exit.text_tail.trim().is_empty() {
            format!(
                "omp exited with {}",
                exit.exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown status".into())
            )
        } else {
            exit.text_tail.trim().to_string()
        };
        self.apply(MachineInput::Failed(task_error("exited", message)));
        self.publish();
    }

    /// 终端标题（OSC 0/2）不直接当任务标题：它只是“omp 可能改了标题”的信号，标题以会话文件为准。
    fn handle_title(&self, title: String) {
        {
            let mut titles = self.terminal_titles.lock();
            if titles.last() == Some(&title) {
                return;
            }
            titles.push(title);
            if titles.len() > TERMINAL_TITLES_KEPT {
                titles.remove(0);
            }
        }
        self.sync_pull_request();
        self.refresh_session_meta();
    }

    /// PR 号只从 omp 自己的终端标题里取：去掉后缀后和会话标题一样，或是没有标题时的占位 `omp`；取最近的一条。
    fn sync_pull_request(&self) {
        let session_title = self.session_title.lock().clone().unwrap_or_default();
        let raw = self
            .terminal_titles
            .lock()
            .iter()
            .rev()
            .find(|title| {
                let shown = clean_omp_title(title);
                shown.is_empty() || shown == session_title
            })
            .cloned();
        let Some(raw) = raw else {
            return;
        };
        let pr = omp_title_pull_request(&raw);
        let changed = {
            let mut number = self.pr_number.lock();
            if *number != pr {
                *number = pr;
                true
            } else {
                false
            }
        };
        if changed {
            self.publish();
        }
    }

    fn handle_cwd(&self, cwd: String) {
        let record = self.record.lock().clone();
        let default = record
            .worktree_path
            .clone()
            .unwrap_or_else(|| self.project.path.clone());
        let next = TspRunner::cwd_override_for(&cwd, &default);
        if record.cwd == next {
            return;
        }
        if let Ok(record) = self.host.persist(&self.id, json!({ "cwd": next })) {
            *self.record.lock() = record;
            self.publish();
        }
    }

    /// 从会话文件读 omp 的标题、备用模型、订阅账号（增量读取，共用文件读取器）。
    /// 文档每帧都变，最多一秒读一次。
    fn refresh_session_meta(&self) {
        self.refresh_session_meta_inner(false);
    }

    /// 输入框卡片变了（一轮结束 / 切了模型）：不等标题那 1 秒节流，马上读新追加的用量和模型。
    /// 对应参考版在费用、上下文或模型名变化时调 `#refreshTotals`。
    fn refresh_session_meta_now(&self) {
        self.refresh_session_meta_inner(true);
    }

    fn refresh_session_meta_inner(&self, force: bool) {
        if !force {
            let now = Instant::now();
            let mut last = self.title_read_at.lock();
            if last.is_some_and(|last| now.duration_since(last) < Duration::from_secs(1)) {
                return;
            }
            *last = Some(now);
        }
        let Some(file) = self.current_session_file() else {
            return;
        };
        if !self.disposed.load(Ordering::SeqCst) {
            let mut held = self.held_session_file.lock();
            if held
                .as_ref()
                .is_none_or(|(held_file, _)| held_file != &file)
            {
                *held = Some((file.clone(), hold_session_file(Path::new(&file))));
            }
        }
        match read_session_snapshot(Path::new(&file)) {
            Ok(snapshot) => {
                let changed = self.apply_session_snapshot(snapshot);
                if changed {
                    self.publish();
                }
            }
            Err(error) => log::warn!("task {} reading its session file failed: {error}", self.id),
        }
    }

    /// 会话文件里的备用模型、订阅账号、token 合计和当前模型；变了才返回 true（标题另由 `on_session_title` 发布）。
    fn apply_session_snapshot(&self, snapshot: SessionFileSnapshot) -> bool {
        let mut changed = false;
        {
            let mut fallback = self.fallback_model.lock();
            if *fallback != snapshot.fallback {
                *fallback = snapshot.fallback;
                changed = true;
            }
        }
        {
            let mut pins = self.credential_pins.lock();
            if *pins != snapshot.pins {
                *pins = snapshot.pins;
                changed = true;
            }
        }
        let totals = total_usage(&snapshot.usage);
        {
            let mut stored = self.session_totals.lock();
            if stored.as_ref() != Some(&totals) {
                *stored = Some(totals);
                changed = true;
            }
        }
        let model = snapshot.model.and_then(|text| {
            let (provider, model_id) = text.split_once('/')?;
            (!provider.is_empty() && !model_id.is_empty())
                .then(|| (provider.to_string(), model_id.to_string()))
        });
        let observed = {
            let mut stored = self.session_model.lock();
            if *stored != model {
                *stored = model.clone();
                changed = true;
            }
            model
        };
        // 会话里确认的模型写回任务记录（omp 内换模型 / 恢复后模型名相同的情况）：
        // 只有没有“刚手选、等会话确认”的键时才写，避免旧会话快照把刚选项盖回去。
        if let Some((provider, model_id)) = observed {
            if self.chosen_key.lock().is_none() {
                let current = self.record.lock().clone();
                let already = current.model.as_ref().is_some_and(|stored| {
                    stored.provider == provider && stored.model_id == model_id
                });
                if !already {
                    if let Ok(record) = self.host.persist(
                        &self.id,
                        json!({ "model": { "provider": provider, "modelId": model_id } }),
                    ) {
                        *self.record.lock() = record;
                        changed = true;
                    }
                }
            }
        }
        self.on_session_title(snapshot.title);
        changed
    }

    /// omp 记在会话文件里的标题：用户改过名（既不是空、也不是临时标题、也不是上次采用的 omp 标题）时不覆盖。
    fn on_session_title(&self, raw: Option<String>) {
        let title = raw.map(|raw| strip_icon_glyphs(&raw)).unwrap_or_default();
        {
            let mut current = self.session_title.lock();
            if current.as_deref() == Some(title.as_str()) {
                return;
            }
            *current = Some(title.clone());
        }
        self.sync_pull_request();
        if title.is_empty() {
            return;
        }
        let current = self.record.lock().title.clone();
        if title == current {
            *self.adopted_title.lock() = Some(title);
            return;
        }
        let provisional = self.provisional_title.lock().clone();
        let adopted = self.adopted_title.lock().clone();
        if !current.is_empty()
            && Some(&current) != provisional.as_ref()
            && Some(&current) != adopted.as_ref()
            && !looks_like_console_title(&current)
        {
            return;
        }
        *self.adopted_title.lock() = Some(title.clone());
        match self.host.persist(&self.id, json!({ "title": title })) {
            Ok(record) => {
                *self.record.lock() = record;
                self.publish();
            }
            Err(error) => log::warn!("task {} saving the omp title failed: {error}", self.id),
        }
    }

    fn persist_session_file(&self) {
        if self.persisting_session_file.swap(true, Ordering::SeqCst) {
            return;
        }
        let file = self.pending_session_file.lock().clone().flatten();
        let result = self.persist_session_file_locked(file);
        self.persisting_session_file.store(false, Ordering::SeqCst);
        match result {
            Ok(()) => self.refresh_session_meta(),
            Err(TaskPersistError::Taken(error)) => {
                *self.taken_session_file.lock() = Some(error.session_file.clone());
                log::warn!(
                    "task {} kept its session file: omp switched to a session that belongs to task {}",
                    self.id,
                    error.owner
                );
            }
            Err(error) => log::warn!(
                "task {} persisting the session file failed: {error}",
                self.id
            ),
        }
    }

    fn persist_session_file_locked(&self, file: Option<String>) -> Result<(), TaskPersistError> {
        let Some(file) = file else {
            return Ok(());
        };
        if self.record.lock().session_file.as_deref() == Some(file.as_str()) {
            return Ok(());
        }
        if self.taken_session_file.lock().as_deref() == Some(file.as_str()) {
            return Ok(());
        }
        if !Path::new(&file).exists() {
            return Ok(());
        }
        let record = self.record.lock().clone();
        // omp 19.2 起回溯 / 撤销回溯在同一个进程里换会话文件：离开的那个记下来，会话列表不另列。
        let left = record
            .session_file
            .as_deref()
            .filter(|previous| *previous != file.as_str() && is_rewind_switch(previous, &file))
            .map(str::to_owned);
        let left_session_files =
            next_left_session_files(record.left_session_files.as_deref(), &file, left.as_deref());
        let mut patch = json!({ "sessionFile": file });
        if record.fork_from.is_some() {
            patch["forkFrom"] = Value::Null;
        }
        if let Some(left) = left_session_files {
            patch["leftSessionFiles"] = json!(left);
        }
        let record = self.host.persist_typed(&self.id, patch)?;
        *self.record.lock() = record;
        // 换了会话文件：之前记的页内叶子位置不算了（条目 id 在复制出的新文件里可能还在，不能只看 id）。
        *self.leaf_override.lock() = None;
        if let Some(left) = left.as_deref() {
            self.host.inherit_session_tags(left, &file);
            let old_ids = crate::features::workflows::task_session_ids(Some(left), &[]);
            let new_id = crate::features::workflows::task_session_ids(Some(&file), &[])
                .into_iter()
                .next();
            if old_ids
                .first()
                .is_some_and(|old| new_id.as_deref() != Some(old.as_str()))
            {
                if let Some(runner) = self.self_ref.lock().as_ref().and_then(Weak::upgrade) {
                    runner.schedule_adopt_workflows(old_ids);
                }
            }
        }
        self.publish();
        Ok(())
    }

    fn touch(&self, at: i64) {
        self.last_active.store(at, Ordering::SeqCst);
        let _ = self.host.persist(&self.id, json!({ "updatedAt": at }));
    }

    // ───── 操作 ─────

    /// 会话文件被删后从记录里清掉，下一次 start 不带 `--resume`，在同一个任务里开新会话。
    fn clear_session_file(&self) -> Result<(), String> {
        let record = self
            .host
            .persist(&self.id, json!({ "sessionFile": null }))?;
        *self.record.lock() = record;
        *self.pending_session_file.lock() = Some(None);
        Ok(())
    }

    fn claim_editor(self: &Arc<Self>) -> EditorClaim {
        self.editor_claims.fetch_add(1, Ordering::SeqCst);
        EditorClaim(Arc::clone(self))
    }

    fn session_missing(&self) -> bool {
        self.machine
            .lock()
            .error
            .as_ref()
            .and_then(|error| error.get("kind"))
            .and_then(Value::as_str)
            == Some("session_missing")
    }

    pub fn send_prompt(self: &Arc<Self>, text: String, when_busy: &str) -> Result<(), String> {
        self.send_prompt_with_target(text, when_busy, None, None)
    }

    /// 带模型 / 思考档位快照的文本发送（输入框吹送）：先把 session 切到这条消息的快照，再发送；
    /// 运行中的 followUp 不再交给 omp `/queue`，而是带着快照进入 Studio 的待发送队列，逐条切模型发送。
    pub fn send_prompt_with_target(
        self: &Arc<Self>,
        text: String,
        when_busy: &str,
        model: Option<(String, String, String)>,
        thinking_level: Option<String>,
    ) -> Result<(), String> {
        if self.session_missing() {
            self.clear_session_file()?;
        }
        self.start()?;
        // 文本发送和带图发送一样，必须和切模型、旁路提问、队列操作、等待队列自动发送串在同一把 ui_lock 里：
        // 否则会撞上后台切模型打开的模型选择器 / 正在驱动的输入框，omp 丢掉 send，而界面已经清空了草稿。
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        let model = model.map(|(provider, model_id, name)| DeferredPromptModel {
            provider,
            model_id,
            name,
        });
        if when_busy == "followUp" && self.working() && !self.has_running_workflows() {
            self.enqueue_deferred_prompt(text, Vec::new(), model, thinking_level)?;
            return Ok(());
        }
        self.apply_prompt_target_locked(model.as_ref(), thinking_level.as_deref())?;
        self.send_prompt_core(&text, &[], when_busy)
    }

    /// 发一条消息（文字或文字 + 图片）的核心路径；调用方负责 `ui_lock`（需要时）和 `submit_gate` 顺序。
    fn send_prompt_core(
        self: &Arc<Self>,
        text: &str,
        images: &[(String, String)],
        when_busy: &str,
    ) -> Result<(), String> {
        if self.session_missing() {
            self.clear_session_file()?;
        }
        self.start()?;
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let target = self.await_composer(&session, true)?;
        // 等前一次 /submit 落定，避免队列操作和紧接着的发送交错。
        let _submit = self.submit_gate.lock();
        // 等锁期间输入框目标可能已经换掉（面板、审批、模型选择器）：拿到 submit 锁后重新读一次。
        let target = self.await_composer(&session, true)?;
        self.set_provisional_title(text);
        let at = now_ms();
        self.touch(at);
        self.publish();
        if images.is_empty() {
            // 运行中的“等这一轮结束再发”用 omp 的 `/queue`；空闲时就是普通的一轮。
            let wire = if when_busy == "followUp" && self.working() {
                follow_up_text(text)
            } else {
                text.to_string()
            };
            // 普通聊天消息发送后必须能在文档里看到新用户消息卡片或新排队条目，才认为 omp 真的接受了。
            // 斜杠命令 / shell 命令的界面变化不一定是用户卡片，app 自己处理它们时不按这个口径等。
            let directive = text.trim_start().starts_with(['/', '!', '$']);
            let confirmation = if directive {
                None
            } else {
                Some(session.probe(|document| {
                    let approval = matches!(
                        find_message_target(document),
                        MessageTarget::Ready { approval: true, .. }
                    );
                    (
                        approval,
                        user_message_count(document),
                        queue_items(document).len(),
                    )
                })?)
            };
            session
                .send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": wire }));
            if let Some((false, users_before, queued_before)) = confirmation {
                session.wait_for(
                    move |document| {
                        message_delivery_observed(document, users_before, queued_before)
                            .then_some(())
                    },
                    Duration::from_millis(CONFIRM_TIMEOUT_MS),
                    "omp did not accept the message; it was not sent",
                )?;
            }
            Ok(())
        } else {
            let follow_up = when_busy == "followUp" && self.working();
            self.send_images_locked(&session, target, text, images, follow_up)
        }
    }

    /// 工作流运行时用户选择“否”：把消息留在主进程，等工作流和前面的工作都结束后再发。
    pub fn defer_prompt(
        self: &Arc<Self>,
        text: String,
        images: Vec<(String, String)>,
        model: Option<(String, String, String)>,
        thinking_level: Option<String>,
    ) -> Result<String, String> {
        let model = model.map(|(provider, model_id, name)| DeferredPromptModel {
            provider,
            model_id,
            name,
        });
        self.enqueue_deferred_prompt(text, images, model, thinking_level)
    }

    /// 把一条消息放进 Studio 的待发送队列（followUp 运行时也走这里）；调用方持有需要的事务锁。
    fn enqueue_deferred_prompt(
        self: &Arc<Self>,
        text: String,
        images: Vec<(String, String)>,
        model: Option<DeferredPromptModel>,
        thinking_level: Option<String>,
    ) -> Result<String, String> {
        if text.trim().is_empty() && images.is_empty() {
            return Err("消息不能为空".into());
        }
        let sequence = self.deferred_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let id = format!("deferred-{sequence}");
        self.deferred_prompts.lock().push(DeferredPrompt {
            id: id.clone(),
            text,
            images,
            created_at: now_ms(),
            model,
            thinking_level,
        });
        self.paused_deferred.store(false, Ordering::SeqCst);
        self.publish();
        self.maybe_schedule_deferred_flush();
        Ok(id)
    }

    /// 从等待工作流的队列里取出指定条目放进草稿（完整文字 + 图片）；移除失败时原队列不动。
    pub fn edit_deferred_prompt(&self, item_id: &str) -> Result<Value, String> {
        let mut prompts = self.deferred_prompts.lock();
        let Some(index) = prompts.iter().position(|prompt| prompt.id == item_id) else {
            return Err("这条待发送消息已经不在了".into());
        };
        let prompt = prompts.remove(index);
        drop(prompts);
        self.publish();
        let images: Vec<Value> = prompt
            .images
            .iter()
            .map(|(mime, data)| json!({ "mimeType": mime, "data": data }))
            .collect();
        let mut draft = json!({ "text": prompt.text });
        if !images.is_empty() {
            draft["images"] = Value::Array(images);
        }
        if let Some(model) = &prompt.model {
            draft["model"] = json!({
                "provider": model.provider,
                "modelId": model.model_id,
                "name": model.name,
            });
        }
        if let Some(level) = &prompt.thinking_level {
            draft["thinkingLevel"] = json!(level);
        }
        Ok(draft)
    }

    pub fn remove_deferred_prompt(&self, item_id: &str) -> Result<(), String> {
        let removed = {
            let mut prompts = self.deferred_prompts.lock();
            let Some(index) = prompts.iter().position(|prompt| prompt.id == item_id) else {
                return Err("这条待发送消息已经不在了".into());
            };
            prompts.remove(index)
        };
        let _ = removed;
        if self.deferred_prompts.lock().is_empty() {
            self.paused_deferred.store(false, Ordering::SeqCst);
        }
        self.publish();
        Ok(())
    }

    pub fn reorder_deferred_prompts(&self, item_ids: &[String]) -> Result<(), String> {
        let mut prompts = self.deferred_prompts.lock();
        if item_ids.len() != prompts.len() {
            return Err("待发送消息列表变了，请再试一次".into());
        }
        let mut reordered = Vec::with_capacity(prompts.len());
        for id in item_ids {
            let Some(index) = prompts.iter().position(|prompt| &prompt.id == id) else {
                return Err("待发送消息列表变了，请再试一次".into());
            };
            if reordered
                .iter()
                .any(|prompt: &DeferredPrompt| &prompt.id == id)
            {
                return Err("待发送消息列表里有重复条目".into());
            }
            reordered.push(prompts[index].clone());
        }
        *prompts = reordered;
        drop(prompts);
        self.publish();
        Ok(())
    }

    /// 立即发送某条等待工作流的消息：不管工作流是否还在跑，发出去并让后续正常流转。
    pub fn send_deferred_prompt_now(self: &Arc<Self>, item_id: &str) -> Result<(), String> {
        let (index, prompt) = {
            let mut prompts = self.deferred_prompts.lock();
            let Some(index) = prompts.iter().position(|prompt| prompt.id == item_id) else {
                return Err("这条待发送消息已经不在了".into());
            };
            (index, prompts.remove(index))
        };
        self.paused_deferred.store(false, Ordering::SeqCst);
        let result = self.send_deferred_prompt_item(&prompt, "steer");
        if let Err(error) = result {
            let mut prompts = self.deferred_prompts.lock();
            let at = index.min(prompts.len());
            prompts.insert(at, prompt);
            drop(prompts);
            self.publish();
            return Err(error);
        }
        self.publish();
        Ok(())
    }

    /// 把 session 的模型 / 思考档位切到快照（调用方持有 `ui_lock` 与输入框占用）。
    fn apply_prompt_target_locked(
        self: &Arc<Self>,
        model: Option<&DeferredPromptModel>,
        thinking_level: Option<&str>,
    ) -> Result<(), String> {
        if let Some(model) = model {
            let current = self
                .chosen_key
                .lock()
                .clone()
                .or_else(|| self.session_model.lock().clone());
            let already = current.as_ref().is_some_and(|(provider, model_id)| {
                provider == &model.provider && model_id == &model.model_id
            });
            if !already {
                self.set_model_locked(&model.provider, &model.model_id)?;
            }
        }
        if let Some(level) = thinking_level {
            if !level.is_empty() {
                let current = self
                    .composer
                    .lock()
                    .as_ref()
                    .and_then(|info| info.effort.clone());
                if current.as_deref() != Some(level) {
                    if self.working() {
                        // 运行中 omp 可能正在流式生成，TSP 的 thinking.cycle 会被忽略：先记目标，等可交互再补切。
                        if self.pending_thinking_level.lock().as_deref() != Some(level) {
                            self.queue_pending_thinking_level_locked(level);
                        }
                    } else {
                        self.set_thinking_level_locked(level)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// 发送一条待发送消息：先把当时记录的模型 / 思考档位切过去，再按普通消息发送。
    /// 选择与发送放在同一次 `ui_lock` 里，避免用户此刻手动切模型插进中间。
    fn send_deferred_prompt_item(
        self: &Arc<Self>,
        prompt: &DeferredPrompt,
        when_busy: &str,
    ) -> Result<(), String> {
        if self.session_missing() {
            self.clear_session_file()?;
        }
        self.start()?;
        // 没有模型快照的快速路径也必须拿 ui_lock：等待队列的自动发送可能和用户的新消息同一个时刻发出。
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.apply_prompt_target_locked(prompt.model.as_ref(), prompt.thinking_level.as_deref())?;
        self.send_prompt_core(&prompt.text, &prompt.images, when_busy)
    }

    /// 工作流和前面的工作都结束了吗？刚发出去的一条要等它那一轮开始/结束（或超时）后才处理下一条。
    fn deferred_prompts_ready(&self) -> bool {
        let machine = self.machine.lock().clone();
        let last_turn_end = machine
            .last_turn
            .as_ref()
            .and_then(|turn| turn.get("endedAt"))
            .and_then(Value::as_i64);
        {
            let mut pending = self.deferred_pending_turn.lock();
            if let Some(previous) = *pending {
                if machine.working
                    || last_turn_end != previous.previous_turn_end
                    || previous.since.elapsed() > Duration::from_millis(DEFERRED_TURN_WAIT_MS)
                {
                    *pending = None;
                } else {
                    return false;
                }
            }
        }
        !self.paused_deferred.load(Ordering::SeqCst)
            && machine.status == "idle"
            && !machine.working
            && machine.dialogs.is_empty()
            && self.has_process()
            && !self.has_running_workflows()
            // 还要等之前的工具 / 子代理 / 旁路提问都收尾（restartable 的口径就是任务此刻真正空闲）。
            && self.restartable()
    }

    fn maybe_schedule_deferred_flush(self: &Arc<Self>) {
        if self.disposed.load(Ordering::SeqCst) || self.deferred_prompts.lock().is_empty() {
            return;
        }
        if self.deferred_flush_scheduled.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = Arc::downgrade(self);
        let result = std::thread::Builder::new()
            .name("deferred-prompt".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(DEFERRED_PROMPT_SETTLE_MS));
                let Some(runner) = weak.upgrade() else {
                    return;
                };
                runner
                    .deferred_flush_scheduled
                    .store(false, Ordering::SeqCst);
                runner.flush_deferred_prompt_if_ready();
            });
        if let Err(error) = result {
            self.deferred_flush_scheduled.store(false, Ordering::SeqCst);
            log::warn!("scheduling deferred prompt flush failed: {error}");
        }
    }

    fn flush_deferred_prompt_if_ready(self: &Arc<Self>) {
        if self.disposed.load(Ordering::SeqCst) || !self.deferred_prompts_ready() {
            return;
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let prompt = {
            let mut prompts = self.deferred_prompts.lock();
            if prompts.is_empty() {
                return;
            }
            prompts.remove(0)
        };
        // 取出来之后任务正好被关掉（标签页关闭 / 归档）：close() 已经清空队列，别再重新拉起进程。
        if self.disposed.load(Ordering::SeqCst)
            || self.generation.load(Ordering::SeqCst) != generation
            || self.session.lock().is_none()
        {
            return;
        }
        let previous_turn_end = self
            .machine
            .lock()
            .last_turn
            .as_ref()
            .and_then(|turn| turn.get("endedAt"))
            .and_then(Value::as_i64);
        *self.deferred_pending_turn.lock() = Some(DeferredPendingTurn {
            since: Instant::now(),
            previous_turn_end,
        });
        self.paused_deferred.store(false, Ordering::SeqCst);
        let result = self.send_deferred_prompt_item(&prompt, "steer");
        if let Err(error) = result {
            *self.deferred_pending_turn.lock() = None;
            if self.generation.load(Ordering::SeqCst) == generation {
                self.deferred_prompts.lock().insert(0, prompt);
                self.publish();
            }
            log::warn!("task {} sending deferred prompt failed: {error}", self.id);
            return;
        }
        self.publish();
        if !self.deferred_prompts.lock().is_empty() {
            // 正常情况下这一轮开始 / 结束的 TSP 帧会重新安排；没有帧时也保证下一条最终被检查到。
            let weak = Arc::downgrade(self);
            let _ = std::thread::Builder::new()
                .name("deferred-prompt-wake".into())
                .spawn(move || {
                    std::thread::sleep(Duration::from_millis(DEFERRED_TURN_WAIT_MS + 50));
                    if let Some(runner) = weak.upgrade() {
                        runner.maybe_schedule_deferred_flush();
                    }
                });
        }
    }

    pub fn send_prompt_images(
        self: &Arc<Self>,
        text: String,
        images: Vec<(String, String)>,
        when_busy: &str,
    ) -> Result<(), String> {
        self.send_prompt_images_with_target(text, images, when_busy, None, None)
    }

    /// 带模型 / 思考档位快照的带图发送；运行中的 followUp 直接带着快照和原图进入 Studio 待发送队列。
    pub fn send_prompt_images_with_target(
        self: &Arc<Self>,
        text: String,
        images: Vec<(String, String)>,
        when_busy: &str,
        model: Option<(String, String, String)>,
        thinking_level: Option<String>,
    ) -> Result<(), String> {
        if self.session_missing() {
            self.clear_session_file()?;
        }
        self.start()?;
        // 粘贴是裸按键：和切模型、回溯这些界面操作一样排队；排到之后重新等输入框，期间通用回填让开。
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        let model = model.map(|(provider, model_id, name)| DeferredPromptModel {
            provider,
            model_id,
            name,
        });
        if when_busy == "followUp" && self.working() && !self.has_running_workflows() {
            self.enqueue_deferred_prompt(text, images, model, thinking_level)?;
            return Ok(());
        }
        self.apply_prompt_target_locked(model.as_ref(), thinking_level.as_deref())?;
        self.send_prompt_core(&text, &images, when_busy)
    }

    /// 带图片的提交（调用方持有 `ui_lock` / `submit_gate` 和输入框占用）：发文字、贴图、提交；
    /// follow-up 同时记下原稿，供之后取回时补回图片。
    fn send_images_locked(
        &self,
        session: &Arc<TspSession>,
        target: (String, String),
        text: &str,
        images: &[(String, String)],
        follow_up: bool,
    ) -> Result<(), String> {
        // omp 19.4.8 对 `/queue` 的图片：排队时保留，Edit / Esc 退回输入框只回文字、丢掉图片。先记下原稿和图片。
        let queued_draft = (follow_up && !text.starts_with(['/', '!', '$']) && !images.is_empty())
            .then(|| QueuedFollowUpImage {
                key: follow_up_image_key(text),
                draft: queued_follow_up_draft(text, images),
            });
        let wire = if follow_up {
            follow_up_text(text)
        } else {
            text.to_string()
        };
        let staged = self.stage_images(images)?;
        let result = self.send_staged_images(session, target, &wire, &staged);
        if result.is_err() {
            for file in &staged {
                let _ = std::fs::remove_file(file);
            }
        } else if let Some(record) = queued_draft {
            self.queued_follow_up_images.lock().push(record);
        }
        result
    }

    fn set_provisional_title(&self, text: &str) {
        if !self.record.lock().title.is_empty() {
            return;
        }
        let title = title_from_prompt(text);
        if title.is_empty() {
            return;
        }
        *self.provisional_title.lock() = Some(title.clone());
        if let Ok(record) = self.host.persist(&self.id, json!({ "title": title })) {
            *self.record.lock() = record;
            self.publish();
        }
    }

    fn stage_images(&self, images: &[(String, String)]) -> Result<Vec<String>, String> {
        use base64::Engine;
        let mut files = Vec::new();
        let result = (|| -> Result<(), String> {
            let dir = self.host.staged_images_root().join(&self.id);
            std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
            let stamp = now_ms();
            for (index, (mime, data)) in images.iter().enumerate() {
                let extension = match mime.as_str() {
                    "image/png" => "png",
                    "image/jpeg" => "jpg",
                    "image/webp" => "webp",
                    "image/gif" => "gif",
                    _ => return Err(format!("unsupported image type {mime}")),
                };
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|error| format!("image data is not base64: {error}"))?;
                let file = dir.join(format!("{stamp}-{index}.{extension}"));
                std::fs::write(&file, bytes).map_err(|error| error.to_string())?;
                files.push(file.to_string_lossy().into_owned());
            }
            Ok(())
        })();
        if let Err(error) = result {
            for file in &files {
                let _ = std::fs::remove_file(file);
            }
            return Err(error);
        }
        Ok(files)
    }

    /// omp 退回输入框的 follow-up 文字（`=> ...`）丢了图片：按文字认领发送时记下的原稿，整份替换。
    fn claim_queued_follow_up_image(&self, restored_text: &str, draft: Value) -> Value {
        if draft
            .get("images")
            .and_then(Value::as_array)
            .is_some_and(|images| !images.is_empty())
        {
            return draft;
        }
        let key = follow_up_image_key(restored_text);
        if key.is_empty() {
            return draft;
        }
        let mut records = self.queued_follow_up_images.lock();
        let Some(index) = records.iter().rposition(|record| record.key == key) else {
            return draft;
        };
        records.remove(index).draft
    }

    /// 恢复 follow-up 草稿时去掉 omp 自己的 `=> ` 排队标记；图片原稿认领成功的草稿本来就不带标记。
    fn strip_restored_follow_up_marker(draft: Value) -> Value {
        let Some(text) = draft.get("text").and_then(Value::as_str) else {
            return draft;
        };
        let cleaned = strip_queue_edit_prefix(text);
        if cleaned == text {
            return draft;
        }
        let mut draft = draft;
        if let Some(object) = draft.as_object_mut() {
            object.insert("text".into(), Value::String(cleaned));
        }
        draft
    }

    /// 没有排队消息、omp 输入框也空着、也没在等 Edit / Esc 退回时，清掉正常执行掉 / 没人认领的 follow-up 原稿。
    fn prune_queued_follow_up_images(&self, doc: &TspDocument) {
        if crate::tsp::composer::has_queued_messages(doc) || foreign_editor_text(doc).is_some() {
            return;
        }
        if self.queue_edit_pending.lock().is_some() {
            return;
        }
        self.queued_follow_up_images.lock().clear();
    }

    /// 取走 omp 输入框里的草稿：读出文字和挂着的图片、发 `edit` 清空、等清空确认；本来就空返回 None。
    /// `allow_follow_up_claim` 只有排队 Edit / Esc 退回时传 true，用来认领带图 follow-up 的原稿。
    fn take_editor_text(
        &self,
        session: &Arc<TspSession>,
        allow_follow_up_claim: bool,
    ) -> Result<Option<Value>, String> {
        let Some(editor) = session.probe(foreign_editor_text)? else {
            return Ok(None);
        };
        let text = editor.text.clone();
        let probe_text = text.clone();
        let draft = session.probe(move |doc| editor_draft(doc, &probe_text))?;
        if allow_follow_up_claim {
            self.queue_edit_pending.lock().take();
        }
        let draft = if allow_follow_up_claim {
            let draft = self.claim_queued_follow_up_image(&text, draft);
            Self::strip_restored_follow_up_marker(draft)
        } else {
            draft
        };
        session.send_event(clear_editor_event(&editor));
        session.wait_for(
            |doc| foreign_editor_text(doc).is_none().then_some(()),
            Duration::from_millis(TAKE_EDITOR_TIMEOUT_MS),
            "omp's input box did not clear",
        )?;
        Ok(Some(draft))
    }

    fn send_staged_images(
        &self,
        session: &Arc<TspSession>,
        target: (String, String),
        text: &str,
        files: &[String],
    ) -> Result<(), String> {
        // 通用回填还没来得及搬走的文字不能混进这条消息。
        let _ = self.take_editor_text(session, false)?;
        for part in image_paste_parts(text, files.len()) {
            match part {
                ImagePart::Text(chunk) => {
                    let editor = session
                        .probe(find_composer_editor_any)
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| ComposerEditor {
                            sf: target.0.clone(),
                            id: target.1.clone(),
                            text: String::new(),
                        });
                    let before = editor.text.clone();
                    session.send_event(append_editor_event(&editor, &chunk));
                    session.wait_for(
                        move |doc| {
                            find_composer_editor_any(doc).filter(|editor| editor.text != before)
                        },
                        Duration::from_millis(CONFIRM_TIMEOUT_MS),
                        "omp's input box did not take the text",
                    )?;
                }
                ImagePart::Image(index) => {
                    let before = session
                        .probe(crate::tsp::composer::pending_image_count)
                        .unwrap_or(0);
                    let replies_before = session.probe(reply_mark)?;
                    let file = files
                        .get(index)
                        .ok_or_else(|| "missing staged image".to_string())?;
                    session.send_keys(image_paste_keys(file));
                    let failure = Arc::new(Mutex::new(None::<String>));
                    let failure_check = Arc::clone(&failure);
                    let waited = session.wait_for(
                        move |doc| {
                            // omp 读不了文件时只回一句话（"Image not found at …" 等），不会挂上图片。新回话不一定是这次粘贴的
                            // （后台作业结束之类），所以只以挂上图片为准，等不到时再以最后一句新回话的原文报错。
                            if let Some(reply) =
                                fresh_replies(doc, &replies_before).into_iter().last()
                            {
                                *failure_check.lock() = Some(reply.text);
                            }
                            (crate::tsp::composer::pending_image_count(doc) > before).then_some(())
                        },
                        Duration::from_millis(CONFIRM_TIMEOUT_MS),
                        "omp did not attach the image",
                    );
                    if let Err(error) = waited {
                        return Err(failure.lock().clone().unwrap_or(error));
                    }
                }
            }
        }
        session.send_event(json!({
            "ev": "action", "sf": target.0, "id": target.1, "act": "submit",
        }));
        // 提交后 omp 清空输入框；清空之前放开的话，通用回填会把刚发出的文字当成预填搬回去。
        session.wait_for(
            |doc| {
                find_composer_editor_any(doc)
                    .is_none_or(|editor| editor.text.is_empty())
                    .then_some(())
            },
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not submit the message",
        )?;
        Ok(())
    }

    fn await_composer(
        &self,
        session: &Arc<TspSession>,
        allow_approval: bool,
    ) -> Result<(String, String), String> {
        let deadline = Instant::now() + Duration::from_millis(COMPOSER_TIMEOUT_MS);
        loop {
            let driving = self.btw_driving.load(Ordering::SeqCst);
            let switching = self.model_switching.load(Ordering::SeqCst);
            let state = session.probe(move |document| {
                // 后台驱动旁路提问 / 内部模型选择器开着时，omp 不会接受主输入框的 send 或命令：
                // 等它结束再拿输入框，避免把消息丢在隐藏的选择器后面。
                if driving || switching {
                    return None;
                }
                match find_message_target(document) {
                    MessageTarget::Panel => Some(Err(TSP_SCREEN_OPEN.to_string())),
                    MessageTarget::Ask => Some(Err(TSP_COMPOSER_UNAVAILABLE.to_string())),
                    MessageTarget::Ready { sf, id, approval } => {
                        // 审批在等时用户消息照发（omp 会拒绝审批并把消息当插话）；切模型、斜杠命令不碰它。
                        if approval && !allow_approval {
                            Some(Err(TSP_COMPOSER_UNAVAILABLE.to_string()))
                        } else {
                            Some(Ok((sf, id)))
                        }
                    }
                    MessageTarget::Pending => None,
                }
            })?;
            match state {
                Some(Ok(target)) => return Ok(target),
                Some(Err(error)) => return Err(error),
                None => {}
            }
            if Instant::now() >= deadline {
                return Err("omp's input box did not become ready in time".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // ───── 会话命令（切模型、思考强度、快慢模式、压缩、斜杠命令） ─────

    fn commands(self: &Arc<Self>) -> TspCommands {
        TspCommands::new(Arc::new(RunnerCommands {
            runner: Arc::clone(self),
        }))
    }

    pub fn delete_session(self: &Arc<Self>, file: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().delete_session(file)
    }

    /// 删除活进程**当前**会话：在 UI 独占内核对调用者看到的文件仍是当前文件，
    /// 再发 `/delete`。omp 的 `/delete` 只删它自己当前打开的会话，记录里的旧路径不能当目标。
    pub fn delete_current_session(self: &Arc<Self>, expected: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        match self.current_session_file() {
            Some(current)
                if crate::tasks::registry::path_key(&current)
                    == crate::tasks::registry::path_key(expected) =>
            {
                self.commands().delete_session(&current)
            }
            Some(_) => Err("the running session changed; retry from the current session".into()),
            None => Ok(()),
        }
    }

    pub fn set_model(self: &Arc<Self>, provider: &str, model_id: &str) -> Result<(), String> {
        if provider.trim().is_empty() || model_id.trim().is_empty() {
            return Err("model key is empty".into());
        }
        if provider.chars().any(char::is_control) || model_id.chars().any(char::is_control) {
            return Err("model key contains control characters".into());
        }
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.set_model_locked(provider, model_id)
    }

    /// 调用方持有 `ui_lock` 和输入框占用：切换 omp 会话模型并写回任务记录。
    fn set_model_locked(self: &Arc<Self>, provider: &str, model_id: &str) -> Result<(), String> {
        self.commands().set_model(provider, model_id)?;
        // 换模型会按新模型重设档位：旧模型的暂存档位作废。
        *self.pending_thinking_level.lock() = None;
        *self.pending_thinking_retry_at.lock() = None;
        // 下次 `--resume` 用这个模型：和 Electron 版一样记进任务记录。
        if let Ok(record) = self.host.persist(
            &self.id,
            json!({ "model": { "provider": provider, "modelId": model_id } }),
        ) {
            *self.record.lock() = record;
            self.publish();
        }
        Ok(())
    }

    pub fn set_thinking_level(self: &Arc<Self>, level: &str) -> Result<(), String> {
        if !crate::tsp::commands::THINKING_LEVELS.contains(&level) {
            return Err(format!("unknown thinking level {level}"));
        }
        let _guard = self.ui_lock.lock();
        if self.working() {
            // omp 流式生成时 TSP action 会被忽略（之前要等 5 秒超时再回退）：立即发布新档位给界面，
            // 真实 omp 的档位等工具阶段 / 本轮结束后由后台补切，不报错、不回弹。
            self.queue_pending_thinking_level_locked(level);
            return Ok(());
        }
        let _claim = self.claim_editor();
        self.set_thinking_level_locked(level)
    }

    /// 调用方持有 `ui_lock` 和输入框占用：omp 可交互时直接切换档位并写回任务记录。
    fn set_thinking_level_locked(self: &Arc<Self>, level: &str) -> Result<(), String> {
        self.commands().set_thinking_level(level)?;
        self.finish_thinking_level_locked(level);
        Ok(())
    }

    /// 调用方持有 `ui_lock`：运行中用户选的档位先记下并发布（TaskState.thinkingLevel 覆盖成目标值），
    /// 同时写进任务记录；omp 真实档位在工具执行 / idle 时由 `apply_pending_thinking` 补切。
    fn queue_pending_thinking_level_locked(self: &Arc<Self>, level: &str) {
        *self.pending_thinking_level.lock() = Some(level.to_string());
        *self.pending_thinking_retry_at.lock() = None;
        if let Ok(record) = self.host.persist(&self.id, json!({ "thinkingLevel": level })) {
            *self.record.lock() = record;
        }
        self.publish();
        self.schedule_pending_thinking();
    }

    fn finish_thinking_level_locked(self: &Arc<Self>, fallback: &str) {
        // omp 会把档位钳到模型支持的档位：记它实际显示的，下次 `--resume` 用。
        let effective = self
            .composer
            .lock()
            .as_ref()
            .and_then(|info| info.effort.clone())
            .unwrap_or_else(|| fallback.to_string());
        *self.pending_thinking_level.lock() = None;
        *self.pending_thinking_retry_at.lock() = None;
        if let Ok(record) = self
            .host
            .persist(&self.id, json!({ "thinkingLevel": effective }))
        {
            *self.record.lock() = record;
        }
        self.publish();
    }

    /// 运行中补切暂存档位：只在 omp 可交互时发送 action —— 工具执行阶段（`running_work`）或本轮结束（idle）；
    /// 流式生成阶段不发会被忽略的动作，不占着 `ui_lock` 干等。
    fn schedule_pending_thinking(self: &Arc<Self>) {
        if self.pending_thinking_level.lock().is_none() {
            return;
        }
        if self.working() && !self.running_work.load(Ordering::SeqCst) {
            return;
        }
        if self.pending_thinking_scheduled.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(at) = *self.pending_thinking_retry_at.lock() {
            if at > Instant::now() {
                self.pending_thinking_scheduled.store(false, Ordering::SeqCst);
                return;
            }
        }
        let weak = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("pending-thinking".to_string())
            .spawn(move || {
                let Some(runner) = weak.upgrade() else {
                    return;
                };
                let outcome = runner.apply_pending_thinking();
                runner.pending_thinking_scheduled.store(false, Ordering::SeqCst);
                if let Err(error) = outcome {
                    *runner.pending_thinking_retry_at.lock() =
                        Some(Instant::now() + Duration::from_millis(600));
                    log::debug!("task {} pending thinking level retry: {error}", runner.id);
                }
            });
        if spawned.is_err() {
            self.pending_thinking_scheduled.store(false, Ordering::SeqCst);
        }
    }

    fn apply_pending_thinking(self: &Arc<Self>) -> Result<(), String> {
        let pending = self.pending_thinking_level.lock().clone();
        let Some(target) = pending else {
            return Ok(());
        };
        if self.working() && !self.running_work.load(Ordering::SeqCst) {
            return Err("omp is still streaming".into());
        }
        let _guard = self.ui_lock.lock();
        if self.working() && !self.running_work.load(Ordering::SeqCst) {
            return Err("omp is still streaming".into());
        }
        if self.pending_thinking_level.lock().as_deref() != Some(target.as_str()) {
            return Ok(());
        }
        let actual = self
            .composer
            .lock()
            .as_ref()
            .and_then(|info| info.effort.clone());
        if actual.as_deref() == Some(target.as_str()) {
            *self.pending_thinking_level.lock() = None;
            self.publish();
            return Ok(());
        }
        let _claim = self.claim_editor();
        self.commands()
            .set_thinking_level_with_timeout(&target, Duration::from_millis(700))?;
        self.finish_thinking_level_locked(&target);
        Ok(())
    }

    pub fn set_fast_mode(self: &Arc<Self>, enabled: bool) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().set_fast_mode(enabled)
    }

    pub fn set_slow_mode(self: &Arc<Self>, enabled: bool) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().set_slow_mode(enabled)
    }

    pub fn focus_subagent(self: &Arc<Self>, name: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().focus_subagent(name)
    }

    pub fn steer_subagent(self: &Arc<Self>, name: &str, text: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().steer_subagent(name, text)
    }

    pub fn kill_subagent(self: &Arc<Self>, name: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().kill_subagent(name)
    }

    pub fn revive_subagent(self: &Arc<Self>, name: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().revive_subagent(name)
    }

    /// 回溯和分叉要求这一轮已经结束：omp 的 `/tree` 在运行中会打断或搅乱这一轮。
    pub fn assert_turn_finished(&self) -> Result<(), String> {
        let dialogs = self.machine.lock().dialogs.clone();
        if self.working()
            || !dialogs.is_empty()
            || self.running_work.load(Ordering::SeqCst)
            || self.revival.active()
        {
            return Err("the session is busy; wait for the current turn to finish".into());
        }
        Ok(())
    }

    fn set_leaf_override(&self, after_entry_id: Option<String>, leaf_id: Option<String>) {
        match after_entry_id {
            Some(after_entry_id) => {
                let file = self.current_session_file();
                *self.leaf_override.lock() = Some((
                    file,
                    LeafOverride {
                        after_entry_id,
                        leaf_id,
                    },
                ));
            }
            None => *self.leaf_override.lock() = None,
        }
    }

    /// 当前会话文件上的叶子位置（含文件）；没有页内回溯、或文件已经换掉时为 None。
    pub fn leaf_override_for_file(&self) -> Option<(String, LeafOverride)> {
        let file = self.current_session_file()?;
        let mut guard = self.leaf_override.lock();
        let Some((stored_file, override_value)) = guard.as_mut() else {
            return None;
        };
        if stored_file.is_none() {
            *stored_file = Some(file.clone());
        }
        if stored_file.as_deref() == Some(file.as_str()) {
            Some((file, override_value.clone()))
        } else {
            *guard = None;
            None
        }
    }

    /// 就地回到一条用户消息之前（列表/侧栏的 Edit）：omp 的 `/tree` 激活用户消息会把叶子移到它的父条目。
    pub fn rewind_to(self: &Arc<Self>, entry_id: &str, summarize: bool) -> Result<(), String> {
        self.assert_turn_finished()?;
        let file = self
            .current_session_file()
            .ok_or_else(|| "this task has no session file yet".to_string())?;
        let entries =
            crate::features::history::session_tree::read_session_entries(Path::new(&file))?;
        let entry = entries
            .iter()
            .find(|entry| entry.id == entry_id)
            .ok_or_else(|| "that message is not in the session file".to_string())?;
        if !crate::features::history::session_tree::is_user_entry(entry) {
            return Err("that is not a user message of this session".into());
        }
        let parent = entry.parent_id.clone();
        let last_entry_id = entries.last().map(|entry| entry.id.clone());
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.ensure_rewind_target(&file)?;
        self.commands().rewind_to(entry_id, summarize)?;
        self.set_leaf_override(last_entry_id, parent);
        Ok(())
    }

    /// 回到任意树节点：`include` 为真时历史包含该节点本身，否则停在它之前；返回要放回输入框的用户文字。
    /// 用户消息只有「之前」一种落点（omp /tree 没有 leaf=user 入口）；要保留某轮回答就操作相邻的 AI Output 节点。
    /// AI Output 的「之前」会跳过整轮工具调用，停在对应的用户消息上。
    pub fn rewind_at(
        self: &Arc<Self>,
        entry_id: &str,
        include: bool,
        summarize: bool,
    ) -> Result<(String, bool), String> {
        self.assert_turn_finished()?;
        let file = self
            .current_session_file()
            .ok_or_else(|| "this task has no session file yet".to_string())?;
        let entries =
            crate::features::history::session_tree::read_session_entries(Path::new(&file))?;
        let user = entries
            .iter()
            .find(|entry| entry.id == entry_id)
            .filter(|entry| crate::features::history::session_tree::is_user_entry(entry));
        if let Some(user) = user {
            if include {
                return Err(
                    "use include=false to rewind a user message, or rewind to the assistant reply to include the answer"
                        .into(),
                );
            }
            let parent = user.parent_id.clone();
            let text = crate::features::history::session_tree::entry_text(user);
            let last_entry_id = entries.last().map(|entry| entry.id.clone());
            let _guard = self.ui_lock.lock();
            let _claim = self.claim_editor();
            self.ensure_rewind_target(&file)?;
            self.commands().rewind_to(entry_id, summarize)?;
            self.set_leaf_override(last_entry_id, parent);
            return Ok((text, summarize));
        }
        if !entries.iter().any(|entry| entry.id == entry_id) {
            return Err("that entry is not in this session".into());
        }
        if !include {
            return Err(
                "use include=true to rewind an assistant reply, or rewind the corresponding user message to go before the turn"
                    .into(),
            );
        }
        let target =
            crate::features::history::session_tree::entry_target_info(&entries, entry_id, true)?;
        // 文件末尾的答案本来就是文件叶子，跳过 /tree 是对的；但页内已经回溯到别处
        // （leaf override 还在）时必须真的移动叶子，否则点回最新回答会被静默吞掉。
        let override_value = self.leaf_override_for_file();
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        // 排队等 UI 独占期间会话可能已经换文件或开始新一轮：旧目标不能再驱动 /tree。
        self.ensure_rewind_target(&file)?;
        if !target.at_file_leaf || override_value.is_some() {
            self.commands().rewind_to(&target.entry_id, summarize)?;
            if target.at_file_leaf || target.last_entry_id.is_none() {
                self.set_leaf_override(None, None);
            } else {
                self.set_leaf_override(target.last_entry_id.clone(), Some(target.entry_id.clone()));
            }
        }
        Ok((String::new(), summarize))
    }

    /// 拿到 UI 独占后核实：会话文件没换、现在确实空闲。读树是在锁外做的，
    /// 排队期间换文件 / 后台工作开始时必须拒绝，而不是用旧目标发 /tree。
    fn ensure_rewind_target(&self, file: &str) -> Result<(), String> {
        self.assert_turn_finished()?;
        match self.current_session_file() {
            Some(current)
                if crate::tasks::pool::path_key_of(&current)
                    == crate::tasks::pool::path_key_of(file) =>
            {
                Ok(())
            }
            _ => Err("the session changed while the tree was open; reopen the tree".into()),
        }
    }

    /// 给会话树里的一个条目打标签 / 清掉标签（label 为 None 或空 = 清除）：活进程走 omp 的 `/tree`。
    pub fn label_entry(
        self: &Arc<Self>,
        entry_id: &str,
        label: Option<&str>,
    ) -> Result<(), String> {
        self.assert_turn_finished()?;
        let file = self.current_session_file();
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands()
            .label_entry(file.as_deref(), entry_id, label)
    }

    pub fn goal(self: &Arc<Self>, op: &str, objective: Option<&str>) -> Result<Value, String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().goal(op, objective)
    }

    pub fn compact(self: &Arc<Self>) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().compact()
    }

    pub fn handoff(self: &Arc<Self>) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().handoff()
    }

    /// Chat Graph 压缩派生会话时用：直接发 omp 的压缩命令（临时进程不进任务表）。
    pub fn compact_command(self: &Arc<Self>, text: &str) -> Result<(), String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands().compact_command(text)
    }

    /// 接管旧 owner 的 workflow run：走插件的 `/workflows adopt <id> <fromSessionId>`，
    /// 等它确认 "Adopted …"。run 记录的落盘只由插件完成。
    pub fn adopt_workflow(
        self: &Arc<Self>,
        run_id: &str,
        from_session_id: &str,
    ) -> Result<(), String> {
        let valid = |value: &str| {
            !value.is_empty()
                && value.len() <= 200
                && value
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        };
        if !valid(run_id) {
            return Err("invalid workflow run id".into());
        }
        if !valid(from_session_id) {
            return Err("invalid workflow owner session id".into());
        }
        // 后台接管绝不能占着 ui_lock 干等：发送消息 / 切模型都排在它后面。忙的任务下一轮 watcher 会重试。
        if !self.has_process() || !self.restartable() {
            return Err("the task is busy; workflow adoption will be retried".into());
        }
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        if !self.restartable() {
            return Err("the task became busy; workflow adoption will be retried".into());
        }
        self.commands().run_notice_command(
            &format!("/workflows adopt {run_id} {from_session_id}"),
            |text: &str| text.starts_with("Adopted "),
        )?;
        Ok(())
    }

    /// 继续一个暂停 / 失败的工作流 run：走插件的 `/workflows resume <id>`，等它确认
    /// "Resumed …"。已完成的 agent 由插件的 journal 回放，不重新调用模型。
    pub fn resume_workflow(self: &Arc<Self>, run_id: &str) -> Result<(), String> {
        let id = run_id.trim();
        if id.is_empty()
            || id.len() > 200
            || !id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        {
            return Err("invalid workflow run id".into());
        }
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        self.commands()
            .run_notice_command(&format!("/workflows resume {id}"), |text: &str| {
                text.starts_with("Resumed ")
            })?;
        Ok(())
    }

    pub fn submit_queued_messages(self: &Arc<Self>) -> Result<(), String> {
        // 先拿队列锁和自己的占用，再数占用：>1 表示除了自己还有别的界面操作在占输入框（和 TS 的 #exclusive 内判定一致）。
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        if self.editor_claims.load(Ordering::SeqCst) > 1
            || self.taking_editor.load(Ordering::SeqCst)
            || self.btw_driving.load(Ordering::SeqCst)
        {
            return Err(TSP_COMPOSER_UNAVAILABLE.into());
        }
        let _submit = self.submit_gate.lock();
        self.commands().submit_queued_messages()
    }

    /// 编辑指定的一条排队消息：把它取回放进 Studio 草稿（返回 RestoredDraft），其余按原顺序放回队列。
    pub fn edit_queued_message(self: &Arc<Self>, item_id: &str) -> Result<Value, String> {
        self.change_queued_messages(QueueChange::Edit { item_id })
    }

    /// 移除指定的一条排队消息：其余按原顺序放回队列，不放进草稿。
    pub fn remove_queued_message(self: &Arc<Self>, item_id: &str) -> Result<(), String> {
        self.change_queued_messages(QueueChange::Remove { item_id })
            .map(|_| ())
    }

    /// 按给定顺序重排队列（只在同类型组内调整）。
    pub fn reorder_queued_messages(self: &Arc<Self>, ordered_ids: &[String]) -> Result<(), String> {
        self.change_queued_messages(QueueChange::Reorder { ordered_ids })
            .map(|_| ())
    }

    /// 立即发送指定的一条排队消息：中断当前轮，只把这一条交给下一个请求；其余条目按原顺序继续排队。
    /// omp 的提交动作会吃掉整个队列，所以多条时先把队列全部取回，只把目标放回队列再触发空提交，
    /// 目标被消费后再把其余条目按原顺序重新排队。
    pub fn submit_queued_message_now(self: &Arc<Self>, item_id: &str) -> Result<(), String> {
        if !self.machine.lock().working {
            return Err("queued messages can only be changed while omp is working".into());
        }
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        let _submit = self.submit_gate.lock();
        // 审批 / 提问 / 面板 / 聚焦子代理 / 输入框有草稿时不能空提交，先按同一守卫拒绝，避免白取回整队。
        let target = session
            .probe(crate::tsp::commands::queued_submit_target)?
            .ok_or_else(|| TSP_COMPOSER_UNAVAILABLE.to_string())?;
        let current = session.probe(queue_items)?;
        if current.is_empty() {
            return Err("there are no queued messages".into());
        }
        if !current.iter().any(|item| item.id == item_id) {
            return Err("the queued message is no longer there".into());
        }
        if current.len() == 1 {
            return self.commands().submit_queued_messages();
        }
        let dequeue_key = self.queue_dequeue_key()?;
        let initial = current;
        let captured = self.withdraw_all_queued(&session, &target, &dequeue_key, &initial)?;
        let Some(target_item) = captured.get(item_id).cloned() else {
            self.restore_withdrawn(&session, &target, &captured);
            return Err("the queued message is no longer there".into());
        };
        if let Err(error) = self.enqueue_withdrawn(&session, &target, &target_item) {
            self.restore_withdrawn(&session, &target, &captured);
            return Err(error);
        }
        if let Err(error) = session.wait_for(
            |doc| (queue_items(doc).len() == 1).then_some(()),
            Duration::from_millis(QUEUE_DEQUEUE_MS),
            "omp did not queue the message for immediate delivery",
        ) {
            let live_len = session
                .probe(queue_items)
                .map(|items| items.len())
                .unwrap_or(0);
            let restore: HashMap<String, WithdrawnQueueItem> = if live_len == 0 {
                captured.clone()
            } else {
                captured
                    .iter()
                    .filter(|(id, _)| *id != item_id)
                    .map(|(id, item)| (id.clone(), item.clone()))
                    .collect()
            };
            self.restore_withdrawn(&session, &target, &restore);
            return Err(error);
        }
        let submit = self.commands().submit_queued_messages();
        let mut remaining: Vec<WithdrawnQueueItem> = captured
            .into_values()
            .filter(|item| item.id != item_id)
            .collect();
        remaining.sort_by_key(|item| item.index);
        if let Err(error) = submit {
            let restore: HashMap<String, WithdrawnQueueItem> = remaining
                .into_iter()
                .map(|item| (item.id.clone(), item))
                .collect();
            self.restore_withdrawn(&session, &target, &restore);
            return Err(error);
        }
        // 目标已交付并开始下一轮；其余条目按原顺序回到队列。输入框节点跨轮一般不变，但重新等一次更稳。
        let next_target = self
            .await_composer(&session, true)
            .unwrap_or_else(|_| target.clone());
        let mut first_error: Option<String> = None;
        for item in &remaining {
            if let Err(error) = self.enqueue_withdrawn(&session, &next_target, item) {
                log::error!(
                    "task {} re-queueing message {} after immediate send failed: {error}",
                    self.id,
                    item.id
                );
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn queue_dequeue_key(&self) -> Result<String, String> {
        self.host
            .queue_dequeue_keys()
            .into_iter()
            .next()
            .ok_or_else(|| "omp's dequeue queued message shortcut is disabled".to_string())
    }

    /// 把 omp 队列全部取回到主进程：期间按住输入框，按 omp 的 Alt+Up 取回顺序逐条取回并清空 omp 输入框。
    /// 出错时把已经取回的条目按原位置放回（调用方直接返回错误）。
    fn withdraw_all_queued(
        &self,
        session: &Arc<TspSession>,
        target: &(String, String),
        dequeue_key: &str,
        initial: &[QueuedItem],
    ) -> Result<HashMap<String, WithdrawnQueueItem>, String> {
        let mut captured: HashMap<String, WithdrawnQueueItem> = HashMap::new();
        let mut remaining = initial.to_vec();
        for expected in pop_order(initial) {
            let index = initial
                .iter()
                .position(|item| item.id == expected.id)
                .unwrap_or_default();
            let live = match session.probe(queue_items) {
                Ok(live) => live,
                Err(error) => {
                    self.restore_withdrawn(session, target, &captured);
                    return Err(error);
                }
            };
            if live != remaining {
                self.restore_withdrawn(session, target, &captured);
                return Err("the queued message list changed; try again".into());
            }
            *self.queue_edit_pending.lock() = Some(Instant::now());
            session.send_keys(dequeue_key.to_string());
            let want_len = remaining.len() - 1;
            let waited = session.wait_for(
                move |doc| {
                    (queue_items(doc).len() == want_len && foreign_editor_text(doc).is_some())
                        .then_some(())
                },
                Duration::from_millis(QUEUE_DEQUEUE_MS),
                "omp did not restore the queued message to its input box",
            );
            if let Err(error) = waited {
                self.queue_edit_pending.lock().take();
                let _ = self.take_editor_text(session, false);
                self.restore_withdrawn(session, target, &captured);
                return Err(error);
            }
            let allow_follow_up_claim = expected.kind == QueuedKind::FollowUp;
            let draft = self.take_editor_text(session, allow_follow_up_claim);
            self.queue_edit_pending.lock().take();
            let draft = match draft {
                Ok(Some(draft)) => draft,
                Ok(None) => {
                    self.restore_withdrawn(session, target, &captured);
                    return Err("omp did not return the queued message to its input box".into());
                }
                Err(error) => {
                    self.restore_withdrawn(session, target, &captured);
                    return Err(error);
                }
            };
            let mut next_remaining = remaining.clone();
            next_remaining.retain(|item| item.id != expected.id);
            let after = session.probe(queue_items);
            let withdrawn = WithdrawnQueueItem {
                id: expected.id.clone(),
                kind: expected.kind,
                index,
                draft,
            };
            match after {
                Ok(live) if live == next_remaining => {
                    captured.insert(withdrawn.id.clone(), withdrawn);
                    remaining = next_remaining;
                }
                Ok(_) => {
                    captured.insert(withdrawn.id.clone(), withdrawn);
                    self.restore_withdrawn(session, target, &captured);
                    return Err("the queued message list changed; try again".into());
                }
                Err(error) => {
                    captured.insert(withdrawn.id.clone(), withdrawn);
                    self.restore_withdrawn(session, target, &captured);
                    return Err(error);
                }
            }
        }
        Ok(captured)
    }

    /// omp 的 TUI 只暴露“取回最后一条排队消息”（Alt+Up 的 `popLastQueuedMessage`）：先所有 Steering 从后往前，
    /// 再所有 Follow-Up 从后往前；没有按条目移除 / 重排的协议。所以这里把队列全部取回主进程（期间 `ui_lock` +
    /// `claim_editor` 挡住其它输入框操作和通用回填），按目标顺序重新发送（Steering 直接 `send`，Follow-Up 发 `/queue`）。
    fn change_queued_messages(self: &Arc<Self>, change: QueueChange<'_>) -> Result<Value, String> {
        if !self.machine.lock().working {
            return Err("queued messages can only be changed while omp is working".into());
        }
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        let _submit = self.submit_gate.lock();
        let target = self.await_composer(&session, true)?;
        let current = session.probe(queue_items)?;
        if current.is_empty() {
            return Err("there are no queued messages".into());
        }
        let desired = match &change {
            QueueChange::Remove { item_id } | QueueChange::Edit { item_id } => {
                without_item(&current, item_id)?
            }
            QueueChange::Reorder { ordered_ids } => validate_reorder(&current, ordered_ids)?,
        };
        let dequeue_key = self.queue_dequeue_key()?;

        let hold_reorder = matches!(change, QueueChange::Reorder { .. });
        if hold_reorder {
            *self.queue_batch_hold.lock() = QueueBatchHold {
                active: true,
                target_len: desired.len(),
                ..QueueBatchHold::default()
            };
        }
        let mut hold_guard = hold_reorder.then(|| QueueHoldGuard {
            runner: Arc::clone(self),
            armed: true,
        });

        let initial = current;
        let mut captured = self.withdraw_all_queued(&session, &target, &dequeue_key, &initial)?;

        let mut enqueued: HashSet<String> = HashSet::new();
        for item in &desired {
            let Some(withdrawn) = captured.get(&item.id) else {
                self.restore_withdrawn_unsent(
                    &session, &target, &initial, &captured, &desired, &enqueued,
                );
                return Err("the queued message list changed; try again".into());
            };
            if let Err(error) = self.enqueue_withdrawn(&session, &target, withdrawn) {
                self.restore_withdrawn_unsent(
                    &session, &target, &initial, &captured, &desired, &enqueued,
                );
                return Err(error);
            }
            enqueued.insert(item.id.clone());
        }
        if let Some(guard) = hold_guard.as_mut() {
            // 等 omp 把目标队列的 TSP 帧推完，由 handle_batch 一次性合成批次发出；超时兜底直接补发，不阻塞操作。
            let deadline = Instant::now() + Duration::from_millis(3_000);
            while self.queue_batch_hold.lock().active && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if self.queue_batch_hold.lock().active {
                self.flush_queue_hold();
            }
            guard.armed = false;
        }
        Ok(match change {
            QueueChange::Edit { item_id } => captured
                .remove(item_id)
                .map(|item| item.draft)
                .unwrap_or(Value::Null),
            QueueChange::Remove { .. } | QueueChange::Reorder { .. } => Value::Null,
        })
    }

    /// 取回中途出错：把已经取回的条目按原来在队列里的先后顺序放回去。
    fn restore_withdrawn(
        &self,
        session: &Arc<TspSession>,
        target: &(String, String),
        captured: &HashMap<String, WithdrawnQueueItem>,
    ) {
        let mut items: Vec<&WithdrawnQueueItem> = captured.values().collect();
        items.sort_by_key(|item| item.index);
        for item in items {
            if let Err(error) = self.enqueue_withdrawn(session, target, item) {
                log::warn!(
                    "task {} restoring queued message {} failed: {error}",
                    self.id,
                    item.id
                );
            }
        }
    }

    /// 重新排队中途出错：把还没放回的目标条目（不含本来就要移除 / 编辑的那条）按原顺序放回。
    #[allow(clippy::too_many_arguments)]
    fn restore_withdrawn_unsent(
        &self,
        session: &Arc<TspSession>,
        target: &(String, String),
        initial: &[QueuedItem],
        captured: &HashMap<String, WithdrawnQueueItem>,
        desired: &[QueuedItem],
        enqueued: &HashSet<String>,
    ) {
        let restore: HashMap<String, WithdrawnQueueItem> = captured
            .iter()
            .filter(|(id, _)| {
                !enqueued.contains(*id)
                    && desired.iter().any(|item| &item.id == *id)
                    && initial.iter().any(|item| &item.id == *id)
            })
            .map(|(id, item)| (id.clone(), item.clone()))
            .collect();
        self.restore_withdrawn(session, target, &restore);
    }

    /// 把取回的一条重新交给 omp：Steering 用普通 `send`，Follow-Up 用 `/queue`；带图片走粘贴编辑器再提交。
    fn enqueue_withdrawn(
        &self,
        session: &Arc<TspSession>,
        target: &(String, String),
        item: &WithdrawnQueueItem,
    ) -> Result<(), String> {
        let text = item
            .draft
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let follow_up = item.kind == QueuedKind::FollowUp;
        let images = draft_images(&item.draft);
        if images.is_empty() {
            let wire = if follow_up {
                follow_up_text(&text)
            } else {
                text
            };
            session.send_event(json!({
                "ev": "send",
                "sf": target.0,
                "id": target.1,
                "text": wire,
            }));
            Ok(())
        } else {
            self.send_images_locked(session, target.clone(), &text, &images, follow_up)
        }
    }

    pub fn run_task_command(self: &Arc<Self>, cmd: &Value) -> Result<String, String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        let kind = cmd.get("kind").and_then(Value::as_str).unwrap_or_default();
        let reply = self.commands().run_task_command(cmd)?;
        if matches!(kind, "dirs" | "addDir" | "removeDir") {
            self.apply_workspace_dirs_output(&reply)?;
        }
        Ok(reply)
    }

    pub fn workspace_dirs(&self) -> Vec<String> {
        self.workspace_dirs.lock().clone()
    }

    /// omp 的 /dirs /add-dir /remove-dir 输出 -> TaskState.workspaceDirs；拒绝或认不出时返回原文错误。
    pub fn apply_workspace_dirs_output(&self, raw: &str) -> Result<Vec<String>, String> {
        use crate::tsp::dirs::{parse_dirs_output, DirsOutput};
        match parse_dirs_output(raw) {
            DirsOutput::Dirs { dirs, .. } => {
                let changed = {
                    let mut current = self.workspace_dirs.lock();
                    if *current == dirs {
                        false
                    } else {
                        *current = dirs.clone();
                        true
                    }
                };
                if changed {
                    self.publish();
                }
                Ok(dirs)
            }
            DirsOutput::Rejected { message, .. } => Err(message),
            DirsOutput::Unparsed { text } => Err(if text.trim().is_empty() {
                "omp returned no output".to_string()
            } else {
                text
            }),
        }
    }

    /// 主进程模型目录刷新后（providers 设置里改了上下文窗口等）推给运行中的任务：换掉缓存并重新发布 TaskState。
    pub fn apply_model_catalog(&self, catalog: Vec<Value>) {
        if catalog.is_empty() {
            return;
        }
        let changed = {
            let mut current = self.catalog.lock();
            if *current == catalog {
                false
            } else {
                *current = catalog;
                true
            }
        };
        if changed {
            self.publish();
        }
    }

    /// 当前会话模型在最新目录里的上下文窗口；目录里没有时 None。
    fn current_model_context_window(&self) -> Option<u64> {
        let catalog = self.model_catalog_for_display();
        let record = self.record.lock().clone();
        let composer = self.composer.lock().clone();
        let chosen = self.chosen_key.lock().clone();
        let session_model = self.session_model.lock().clone();
        resolve_model(
            &record,
            composer.as_ref(),
            &catalog,
            chosen.as_ref(),
            session_model.as_ref(),
        )
        .and_then(|model| model.get("contextWindow").and_then(Value::as_u64))
    }

    /// 模型选择器打开时取目录：已有缓存（当前任务目录或启动缓存）立即返回，不挡选择器；
    /// 目录最多每 30 秒在后台现读一次（stale-while-revalidate），读到新目录 / 新 provider 再推给任务。
    pub fn list_models(self: &Arc<Self>) -> Vec<Value> {
        let cached = self.model_catalog_for_display();
        if cached.is_empty() {
            // 完全没有缓存（首次启动且启动缓存也空）：只能同步现读一次。
            let fresh = self.host.model_catalog(false);
            if !fresh.is_empty() {
                *self.catalog_refreshed_at.lock() = Some(Instant::now());
                self.apply_model_catalog(fresh.clone());
            }
            return fresh;
        }
        let due = self
            .catalog_refreshed_at
            .lock()
            .map_or(true, |at| at.elapsed() >= MODEL_CATALOG_REFRESH_TTL);
        if due && !self.catalog_refreshing.swap(true, Ordering::SeqCst) {
            *self.catalog_refreshed_at.lock() = Some(Instant::now());
            let runner = Arc::clone(self);
            std::thread::spawn(move || {
                let fresh = runner.host.model_catalog(true);
                if !fresh.is_empty() {
                    runner.apply_model_catalog(fresh);
                }
                runner.catalog_refreshing.store(false, Ordering::SeqCst);
            });
        }
        cached
    }

    pub fn read_context(self: &Arc<Self>) -> Result<Option<Value>, String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        let model_window = self.current_model_context_window();
        let report = self.commands().read_context()?;
        Ok(report.map(|mut report| {
            crate::tsp::commands::adjust_context_report_window(&mut report, model_window);
            serde_json::to_value(report).unwrap_or(Value::Null)
        }))
    }

    pub fn read_context_detail(self: &Arc<Self>) -> Result<Option<Value>, String> {
        let _guard = self.ui_lock.lock();
        let _claim = self.claim_editor();
        let model_window = self.current_model_context_window();
        let detail = self.commands().read_context_detail()?;
        Ok(detail.map(|mut detail| {
            crate::tsp::commands::adjust_context_report_window(&mut detail.report, model_window);
            serde_json::to_value(detail).unwrap_or(Value::Null)
        }))
    }

    pub fn stop(self: &Arc<Self>) -> Value {
        let empty = json!({
            "steering": [], "followUp": [], "imagesDropped": false,
            "truncated": false, "aborted": true, "backgroundWork": false,
        });
        let session = self.session.lock().clone();
        let Some(session) = session else {
            return empty;
        };
        if !self.machine.lock().working {
            return empty;
        }
        // 旁路提问的弹窗开着时 Esc 会落在它上面：先取消旁路提问、关弹窗、等它撤掉，再给主轮发 Esc。
        {
            let host = RunnerBtwYield {
                runner: self,
                session: &session,
            };
            crate::tsp::btw::yield_to_main(&host);
        }
        // 让开期间进程可能已经退出（omp 崩溃、标签页被关）：没有可停的，也不往已退出的 pty 写 Esc。
        if session.has_exited()
            || !self
                .session
                .lock()
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &session))
        {
            return empty;
        }
        // Stop 后不要立刻把 Studio 队列里的“稍后”消息自动发出去：留在队列里等用户决定。
        if !self.deferred_prompts.lock().is_empty() {
            self.paused_deferred.store(true, Ordering::SeqCst);
        }
        let had_queue = session
            .probe(crate::tsp::composer::has_queued_messages)
            .unwrap_or(false);
        let had_follow_up = had_queue
            && session
                .probe(has_queued_follow_up_messages)
                .unwrap_or(false);
        self.stop_requested.store(true, Ordering::SeqCst);
        // 有排队消息时 omp 把它们写回自己的输入框：这条路径自己读、自己清，通用回填先让开。
        let claim = had_queue.then(|| self.claim_editor());
        if had_queue {
            *self.queue_edit_pending.lock() = Some(Instant::now());
        }
        session.send_keys("\x1b".into());
        let mut steering = Vec::new();
        if had_queue {
            match session
                .wait_for(
                    foreign_editor_text,
                    Duration::from_millis(QUEUE_RESTORE_MS),
                    "omp did not return the queued message to its input box",
                )
                .and_then(|_| self.take_editor_text(&session, had_follow_up))
            {
                Ok(Some(draft)) => steering.push(draft),
                Ok(None) => {}
                Err(error) => log::warn!(
                    "task {} taking back the queued message failed: {error}",
                    self.id
                ),
            }
            self.queue_edit_pending.lock().take();
        }
        drop(claim);
        json!({
            "steering": steering, "followUp": [], "imagesDropped": false,
            "truncated": false, "aborted": true, "backgroundWork": false,
        })
    }

    pub fn rename(&self, title: String) -> Result<(), String> {
        let record = self.host.persist(&self.id, json!({ "title": title }))?;
        *self.record.lock() = record;
        self.publish();
        Ok(())
    }

    pub fn set_archived(&self, archived: bool) -> Result<(), String> {
        let record = self
            .host
            .persist(&self.id, json!({ "archived": archived }))?;
        *self.record.lock() = record;
        Ok(())
    }

    pub fn send_event(&self, event: Value) -> Result<(), String> {
        if event.get("ev").and_then(Value::as_str) == Some("action")
            && event.get("act").and_then(Value::as_str) == Some("queue.edit")
            && !event
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.contains("Steering"))
        {
            *self.queue_edit_pending.lock() = Some(Instant::now());
        }
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        session.send_event(event);
        Ok(())
    }

    pub fn send_keys(&self, data: String) -> Result<(), String> {
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        session.send_keys(data);
        Ok(())
    }

    pub fn resize(&self, cols: u16) {
        if let Some(session) = self.session.lock().clone() {
            session.resize(cols);
        }
    }

    pub fn set_appearance(&self, dark: bool, reduce_motion: bool) {
        if let Some(session) = self.session.lock().clone() {
            session.set_appearance(crate::tsp::session::Appearance {
                dark,
                reduce_motion,
            });
        }
    }

    pub fn tsp_snapshot(&self) -> Value {
        let session = self.session.lock().clone();
        let (seq, document) = match session {
            Some(session) => match session.snapshot() {
                Ok((seq, document)) => (self.seq_base.load(Ordering::SeqCst) + seq, document),
                Err(_) => (0, empty_snapshot()),
            },
            None => self
                .final_snapshot
                .lock()
                .as_ref()
                .map(|snapshot| (snapshot.seq, snapshot.document.clone()))
                .unwrap_or_else(|| (0, empty_snapshot())),
        };
        json!({ "taskId": self.id, "seq": seq, "document": document })
    }

    pub fn tsp_seq(&self) -> u64 {
        match self.session.lock().clone() {
            Some(session) => self.seq_base.load(Ordering::SeqCst) + session.flushed_seq(),
            None => self
                .final_snapshot
                .lock()
                .as_ref()
                .map(|snapshot| snapshot.seq)
                .unwrap_or(0),
        }
    }

    pub fn tsp_blob(&self, id: &str) -> Option<Value> {
        // 先放掉 session 锁再等：会话线程忙时 blob 最多等 30 秒，不能攥着锁挡住退出 / 重启。
        let session = self.session.lock().clone();
        if let Some(session) = session {
            return session.blob(id.to_string());
        }
        self.final_snapshot
            .lock()
            .as_ref()
            .and_then(|snapshot| snapshot.blobs.get(id))
            .map(|blob| json!({ "mime": blob.mime, "data": blob.data }))
    }
}

/// 命令层对运行时的依赖（`TspCommandsHost`）；持有 Arc 才能起进程。
struct RunnerCommands {
    runner: Arc<TspRunner>,
}

impl TspCommandsHost for RunnerCommands {
    fn start(&self) -> Result<(), String> {
        self.runner.start()
    }

    fn session(&self) -> Option<Arc<TspSession>> {
        self.runner.session.lock().clone()
    }

    fn await_composer(&self) -> Result<(String, String), String> {
        let session = self
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        self.runner.await_composer(&session, false)
    }

    fn working(&self) -> bool {
        self.runner.machine.lock().working
    }

    fn composer_info(&self) -> Option<ComposerInfo> {
        self.runner.composer.lock().clone()
    }

    fn chosen_key(&self) -> Option<(String, String)> {
        self.runner.chosen_key.lock().clone()
    }

    fn set_chosen_key(&self, key: Option<(String, String)>) {
        *self.runner.chosen_key.lock() = key;
    }

    fn set_model_switching(&self, switching: bool) {
        if self
            .runner
            .model_switching
            .swap(switching, Ordering::SeqCst)
            != switching
        {
            self.runner.publish();
        }
    }

    fn sync_composer(&self) {
        self.runner.sync_composer();
    }

    fn goal(&self) -> Option<Value> {
        self.runner.goal.lock().clone()
    }

    fn expect_goal_objective(&self, objective: &str) {
        *self.runner.goal_fallback.lock() = objective.to_string();
    }

    fn set_slow_enabled(&self, enabled: bool) {
        self.runner.slow_enabled.store(enabled, Ordering::SeqCst);
        self.runner.publish();
    }

    fn set_observed_thinking_levels(&self, levels: Vec<String>) {
        self.runner.set_observed_levels(levels);
    }
}

fn empty_snapshot() -> DocumentSnapshot {
    DocumentSnapshot {
        surfaces: Vec::new(),
        blob_ids: Vec::new(),
        reveal_seq: 0,
    }
}

fn strip_icon_glyphs(text: &str) -> String {
    text.chars()
        .filter(
            |ch| !matches!(*ch as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD),
        )
        .collect::<String>()
        .trim()
        .to_string()
}

fn omp_title_pull_request(raw: &str) -> Option<i64> {
    let title = strip_icon_glyphs(raw);
    let (_, number) = title.rsplit_once(" · #")?;
    let number = number.trim();
    if number.is_empty() || !number.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

fn clean_omp_title(raw: &str) -> String {
    let title = strip_icon_glyphs(raw);
    let title = match title.rsplit_once(" · #") {
        Some((head, number))
            if !number.is_empty() && number.chars().all(|ch| ch.is_ascii_digit()) =>
        {
            head.trim()
        }
        _ => title.as_str(),
    };
    if title == "omp" {
        String::new()
    } else {
        title.to_string()
    }
}

#[cfg(test)]
mod cwd_tests {
    use super::*;

    #[test]
    fn default_cwd_is_not_persisted_as_an_override() {
        assert_eq!(
            TspRunner::cwd_override_for("/work/project", "/work/project"),
            None
        );
        #[cfg(windows)]
        assert_eq!(
            TspRunner::cwd_override_for("C:\\Work\\Project", "c:\\work\\project"),
            None
        );
        assert_eq!(
            TspRunner::cwd_override_for("/work/project/sub", "/work/project"),
            Some("/work/project/sub".into())
        );
    }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn parses_pull_request_suffix_and_cleans_titles() {
        assert_eq!(omp_title_pull_request("Fix tests · #12"), Some(12));
        assert_eq!(omp_title_pull_request("\u{e0b0} Fix tests · #7"), Some(7));
        assert_eq!(omp_title_pull_request("Fix tests"), None);
        assert_eq!(clean_omp_title("Fix tests · #12"), "Fix tests");
        assert_eq!(clean_omp_title("omp · #12"), "");
        assert_eq!(clean_omp_title("omp"), "");
    }
}

// ───── /btw 旁路提问 ─────

enum SelectedBtwId {
    Real(String),
    Live,
}

fn normalize_question(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn btw_turn_json(
    view: &crate::tsp::btw::BtwTurnView,
    base: Option<&Value>,
    now: i64,
    last: bool,
) -> Value {
    let base = base.filter(|base| {
        base.get("question").and_then(Value::as_str) == Some(view.question.as_str())
    });
    let status = if !last {
        base.and_then(|base| base.get("status"))
            .and_then(Value::as_str)
            .filter(|status| *status != "running")
            .unwrap_or(view.status.as_str())
    } else {
        view.status.as_str()
    };
    let same = base.is_some_and(|base| {
        base.get("answer").and_then(Value::as_str) == Some(view.answer.as_str())
            && base.get("status").and_then(Value::as_str) == Some(status)
            && base.get("error").and_then(Value::as_str) == view.error.as_deref()
    });
    let created_at = base
        .and_then(|base| base.get("createdAt"))
        .and_then(Value::as_i64)
        .unwrap_or(now);
    let updated_at = if same {
        base.and_then(|base| base.get("updatedAt"))
            .and_then(Value::as_i64)
            .unwrap_or(now)
    } else {
        now
    };
    let mut value = json!({
        "question": view.question,
        "answer": view.answer,
        "status": status,
        "createdAt": created_at,
        "updatedAt": updated_at,
    });
    if let Some(error) = &view.error {
        value["error"] = json!(error);
    }
    value
}

fn btw_record_json(
    id: &str,
    turns: &[crate::tsp::btw::BtwTurnView],
    base: Option<&Value>,
    now: i64,
) -> Option<Value> {
    let first = turns.first()?;
    let mut record = btw_turn_json(first, base, now, turns.len() == 1);
    record["id"] = json!(id);
    record["leafId"] = base
        .and_then(|base| base.get("leafId"))
        .cloned()
        .unwrap_or(Value::Null);
    if turns.len() > 1 {
        let follow_ups: Vec<Value> = turns
            .iter()
            .enumerate()
            .skip(1)
            .map(|(index, turn)| {
                let previous = base
                    .and_then(|base| base.get("followUps"))
                    .and_then(Value::as_array)
                    .and_then(|items| items.get(index - 1));
                btw_turn_json(turn, previous, now, index + 1 == turns.len())
            })
            .collect();
        record["followUps"] = json!(follow_ups);
    }
    Some(record)
}

/// 面板给这一问选的模型和思考档位（IPC `askBtw` 的第四个参数）。
#[derive(Clone, Debug, PartialEq)]
pub struct BtwAskModel {
    pub provider: String,
    pub model_id: String,
    pub thinking_level: Option<String>,
}

impl BtwAskModel {
    /// 校验渲染进程传来的选择（不可信输入）：键非空、无控制字符、长度有界；档位必须是 omp 认的。
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let key = value
            .get("key")
            .ok_or_else(|| "model.key 必须是对象".to_string())?;
        let provider = crate::commands::arg::string(
            key.get("provider").unwrap_or(&Value::Null),
            "model.key.provider",
        )?;
        let model_id = crate::commands::arg::string(
            key.get("modelId").unwrap_or(&Value::Null),
            "model.key.modelId",
        )?;
        for (name, text) in [
            ("model.key.provider", &provider),
            ("model.key.modelId", &model_id),
        ] {
            if text.trim().is_empty() {
                return Err(format!("{name} 不能为空"));
            }
            if crate::commands::arg::utf16_len(text) > 200 {
                return Err(format!("{name} 超过 200 个字符"));
            }
            if text.chars().any(char::is_control) {
                return Err(format!("{name} 含有控制字符"));
            }
        }
        let thinking_level = match value.get("thinkingLevel") {
            None | Some(Value::Null) => None,
            Some(level) => {
                let level = crate::commands::arg::string(level, "model.thinkingLevel")?;
                if !crate::tsp::commands::THINKING_LEVELS.contains(&level.as_str()) {
                    return Err(format!("model.thinkingLevel 不是已知的档位: {level}"));
                }
                Some(level)
            }
        };
        Ok(Self {
            provider,
            model_id,
            thinking_level,
        })
    }
}

/// 面板的选择换上去之后、问完要换回的原值。
struct BtwModelRestore {
    /// 每次换一个号：换回只认自己那一次（新的提问已经顶掉它就什么都不做）。
    id: u64,
    original_model: (String, String),
    original_thinking: Option<String>,
    /// 我们换上去的临时模型：换回前先比较，用户自己改过就不动。
    temporary: (String, String),
}

/// 这条旁路提问还在跑（omp 同一时刻只许一条）：状态是 running，或最后一条追问是 running。
fn btw_record_running(record: &Value) -> bool {
    record
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| status == "running")
        || record
            .get("followUps")
            .and_then(Value::as_array)
            .and_then(|turns| turns.last())
            .and_then(|turn| turn.get("status"))
            .and_then(Value::as_str)
            == Some("running")
}

/// 面板的选择和会话当前的一致时不用换（也就没有换回）：模型相同，且没选档位或选的档位就是当前档位。
fn btw_switch_needed(
    choice: &BtwAskModel,
    current: Option<&(String, String)>,
    current_level: Option<&str>,
) -> bool {
    let same_model =
        current.is_some_and(|key| key.0 == choice.provider && key.1 == choice.model_id);
    if !same_model {
        return true;
    }
    choice
        .thinking_level
        .as_deref()
        .is_some_and(|level| Some(level) != current_level)
}

struct BtwDriving<'a>(&'a AtomicBool);

impl<'a> BtwDriving<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self(flag)
    }
}

impl Drop for BtwDriving<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl TspRunner {
    fn btw_record_by_question(&self, question: &str) -> Option<Value> {
        let wanted = normalize_question(question);
        self.btw_records
            .lock()
            .iter()
            .find(|record| {
                record
                    .get("question")
                    .and_then(Value::as_str)
                    .is_some_and(|value| normalize_question(value) == wanted)
            })
            .cloned()
    }

    fn btw_upsert(&self, record: Value) {
        let id = record
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut records = self.btw_records.lock();
        let previous = records
            .iter()
            .find(|candidate| candidate.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .cloned();
        if previous.as_ref() == Some(&record) {
            return;
        }
        let delta = previous.as_ref().and_then(|previous| {
            let before = previous
                .get("followUps")
                .and_then(Value::as_array)
                .and_then(|items| items.last())
                .unwrap_or(previous);
            let after = record
                .get("followUps")
                .and_then(Value::as_array)
                .and_then(|items| items.last())
                .unwrap_or(&record);
            let before_answer = before
                .get("answer")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let after_answer = after
                .get("answer")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let same_turns = previous
                .get("followUps")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0)
                == record
                    .get("followUps")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
            (same_turns
                && before.get("status") == after.get("status")
                && after_answer.len() > before_answer.len()
                && after_answer.starts_with(before_answer))
            .then(|| after_answer[before_answer.len()..].to_string())
        });
        if let Some(index) = records
            .iter()
            .position(|candidate| candidate.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            records[index] = record.clone();
        } else {
            records.push(record.clone());
        }
        records.sort_by_key(|record| {
            std::cmp::Reverse(record.get("createdAt").and_then(Value::as_i64).unwrap_or(0))
        });
        records.truncate(50);
        drop(records);
        let event = match delta {
            Some(delta) if !delta.is_empty() => {
                json!({ "type": "delta", "recordId": id, "delta": delta })
            }
            _ => json!({ "type": "record", "record": record }),
        };
        self.host
            .on_btw(json!({ "taskId": self.id, "event": event }));
    }

    fn sync_btw(&self, doc: &crate::tsp::document::TspDocument) {
        let now = now_ms();
        let view = crate::tsp::btw::find_btw_view(doc);
        let notes = crate::tsp::btw::find_btw_notes(doc);
        // 弹窗和便签合成话题列表：（便签的 `sf:id`，会话给的真实话题 id，各问）。
        let mut topics: Vec<(
            Option<String>,
            Option<String>,
            Vec<crate::tsp::btw::BtwTurnView>,
        )> = Vec::new();
        if let Some(view) = &view {
            if !view.turns.is_empty() {
                let selected = view.list.as_ref().and_then(|list| list.selected.clone());
                topics.push((None, selected, view.turns.clone()));
            }
        }
        for note in &notes {
            if !note.turns.is_empty() {
                let key = format!("{}:{}", note.sf, note.id);
                topics.push((Some(key), None, note.turns.clone()));
            }
        }
        for (note_key, selected, turns) in topics {
            let question = turns
                .first()
                .map(|turn| turn.question.clone())
                .unwrap_or_default();
            let (id, base) = match note_key {
                // 便签（omp 19 的新问题）：先看绑定；没绑定过的按"同问题的记录只有一条"认，提问期间不猜（参考版 #syncNote）。
                Some(key) => {
                    let wanted = normalize_question(&question);
                    let bound = self.btw_note_records.lock().get(&key).cloned();
                    let resolved = {
                        let records = self.btw_records.lock();
                        resolve_btw_note_id(
                            bound.as_ref(),
                            &wanted,
                            self.btw_driving.load(Ordering::SeqCst),
                            &records,
                        )
                    };
                    let Some(id) = resolved else { continue };
                    let base = self
                        .btw_records
                        .lock()
                        .iter()
                        .find(|record| btw_id(record) == id)
                        .cloned();
                    self.btw_note_records
                        .lock()
                        .insert(key, (id.clone(), wanted));
                    (id, base)
                }
                // 弹窗：会话给出了真实话题 ID（selected）时以它为准；旧的内存临时 ID 不能再并排存在。
                None => {
                    let base = self.btw_record_by_question(&question);
                    let base_id = base
                        .as_ref()
                        .and_then(|base| base.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let id = match (base_id.as_deref(), selected) {
                        (Some(base), Some(selected))
                            if base.starts_with("live:") && !selected.starts_with("live:") =>
                        {
                            SelectedBtwId::Real(selected)
                        }
                        (Some(base), _) => SelectedBtwId::Real(base.to_string()),
                        (None, Some(selected)) => SelectedBtwId::Real(selected),
                        _ => SelectedBtwId::Live,
                    };
                    let id = match id {
                        SelectedBtwId::Real(id) => id,
                        SelectedBtwId::Live => {
                            format!("live:{}", self.btw_seq.fetch_add(1, Ordering::SeqCst) + 1)
                        }
                    };
                    if base_id.as_deref().is_some_and(|base| base != id) {
                        let base = base_id.clone();
                        self.btw_records.lock().retain(|record| {
                            record.get("id").and_then(Value::as_str) != base.as_deref()
                        });
                    }
                    (id, base)
                }
            };
            if let Some(record) = btw_record_json(&id, &turns, base.as_ref(), now) {
                self.btw_upsert(record);
            }
        }
        if view.is_none() {
            // 弹窗已经撤掉（omp 处理了 close）：下次追问不必再等它。
            *self.btw_closed_overlay.lock() = None;
        }
        if let Some(view) = view {
            let running = crate::tsp::btw::btw_view_running(&view);
            let should_close =
                !self.btw_driving.load(Ordering::SeqCst) && !running && view.composer.is_none();
            let mut closed = self.btw_closed_overlay.lock();
            if should_close && closed.as_deref() != Some(view.overlay_id.as_str()) {
                if let Some(id) = view.buttons.get("close") {
                    if let Some(session) = self.session.lock().clone() {
                        let _ = session.send_event(json!({
                            "ev": "action", "sf": view.sf, "id": id, "act": "close",
                        }));
                        *closed = Some(view.overlay_id.clone());
                    }
                }
            }
        }
    }

    pub fn btw_records(&self) -> Vec<Value> {
        self.btw_records.lock().clone()
    }

    pub fn ask_btw(
        self: &Arc<Self>,
        question: &str,
        record_id: Option<&str>,
        model: Option<&BtwAskModel>,
    ) -> Result<String, String> {
        let question = question.trim().to_string();
        if question.is_empty() {
            return Err("the question is empty".into());
        }
        if !crate::tsp::btw::btw_question_ok(&question) {
            return Err("the question is too long".into());
        }
        let _lock = self.ui_lock.lock();
        self.start()?;
        let session = self
            .session
            .lock()
            .clone()
            .ok_or_else(|| "the omp process exited".to_string())?;
        // 面板里的临时话题 id 只有磁盘上的真 id 才能用来追问；先并一次，再按映射翻译调用方传来的 id。
        let remap = self.reload_btw();
        let record_id =
            record_id.map(|id| remap.get(id).cloned().unwrap_or_else(|| id.to_string()));
        if let Some(id) = record_id.as_deref() {
            if !self
                .btw_records
                .lock()
                .iter()
                .any(|record| btw_id(record) == id)
            {
                return Err(format!("Unknown /btw topic: {id}"));
            }
        }
        if self.btw_records.lock().iter().any(btw_record_running) {
            return Err("A /btw question is still running; cancel it first".into());
        }
        // 上一问问完时没轮上换回（比如界面一直占着）：这里补上。此时没有提问在跑，换回不会打断谁。
        self.settle_btw_restore_locked(None);
        // `await_composer` deliberately refuses to use the composer while `btw_driving` is set:
        // find the main composer first, then mark the side question as driving (reference `#host.composer()` order).
        let (sf, id) = self.await_composer(&session, false)?;
        // 面板给这一问选了别的模型：omp 的旁路提问用会话当前的模型，所以先换过去（换不过去就整个失败，不偷偷用别的）。
        let restore = match model {
            Some(choice) => self.switch_btw_model_locked(choice)?,
            None => None,
        };
        let _driving = BtwDriving::new(&self.btw_driving);
        let result = self.ask_btw_driving(&session, &sf, &id, record_id.as_deref(), &question);
        match (result, restore) {
            (Ok(id), Some(restore)) => {
                self.spawn_btw_restore_watch(restore);
                Ok(id)
            }
            (Err(error), Some(restore)) => {
                // 提问没起来：别把会话留在临时模型上（换回要经 omp 的输入框，先放开驱动标记）。
                drop(_driving);
                self.settle_btw_restore_locked(Some(restore));
                Err(error)
            }
            (result, _) => result,
        }
    }

    /// ask_btw 的后半段（输入框已找到、驱动标记已立、模型已换好）：开新话题或追问，返回话题 id。
    fn ask_btw_driving(
        &self,
        session: &Arc<TspSession>,
        sf: &str,
        id: &str,
        record_id: Option<&str>,
        question: &str,
    ) -> Result<String, String> {
        if let Some(record_id) = record_id {
            return self.follow_up_btw(session, sf, id, record_id, question);
        }
        // 先记下当下的弹窗和便签：等的是"新出现的"那个（参考版 #askNew）。只看第一张便签不够——
        // omp 19 的新问题往后加便签，同一个问题问第二次时按文字又会认成上一张。
        let prior = session
            .probe(|doc| {
                Some((
                    crate::tsp::btw::find_btw_view(doc).map(|view| view.overlay_id),
                    crate::tsp::btw::find_btw_notes(doc)
                        .into_iter()
                        .map(|note| format!("{}:{}", note.sf, note.id))
                        .collect::<HashSet<String>>(),
                ))
            })
            .ok()
            .flatten()
            .unwrap_or_default();
        let (prior_overlay, prior_notes) = prior;
        let text = format!("/btw {question}");
        session.send_event(json!({ "ev": "send", "sf": sf, "id": id, "text": text }));
        let wanted = normalize_question(question);
        let wait_wanted = wanted.clone();
        let opened = session.wait_for(
            move |doc| {
                let asked = |turns: &[crate::tsp::btw::BtwTurnView]| {
                    turns
                        .first()
                        .is_some_and(|turn| normalize_question(&turn.question) == wait_wanted)
                };
                if let Some(view) = crate::tsp::btw::find_btw_view(doc) {
                    // omp 18：新弹窗（overlayId 变了）。
                    if prior_overlay.as_deref() != Some(view.overlay_id.as_str())
                        && asked(&view.turns)
                    {
                        return Some(None);
                    }
                }
                // omp 19：main 里新加的便签。
                crate::tsp::btw::find_btw_notes(doc)
                    .into_iter()
                    .find(|note| {
                        !prior_notes.contains(&format!("{}:{}", note.sf, note.id))
                            && asked(&note.turns)
                    })
                    .map(Some)
            },
            Duration::from_secs(8),
            "omp did not open the /btw panel",
        )?;
        if let Some(note) = opened {
            // 新出现的这张便签就是这一问：绑一个临时 id（参考版 #askNew）。同一个问题问第二次时不按文字猜。
            let id = format!("live:{}", self.btw_seq.fetch_add(1, Ordering::SeqCst) + 1);
            self.btw_note_records
                .lock()
                .insert(format!("{}:{}", note.sf, note.id), (id, wanted));
        }
        if let Ok(Some(doc)) = session.probe(|doc| Some(doc.clone())) {
            self.sync_btw(&doc);
        }
        // 参考版 #realId：等磁盘记录落下来，把临时 id 换成真 id（最多 6 次 × 150ms；等不到先用临时的）。
        for attempt in 0..=6 {
            let current = self.btw_record_by_question(question);
            if let Some(record) = current {
                let id = btw_id(&record).to_string();
                if !id.starts_with("live:") || attempt >= 6 || self.current_session_file().is_none()
                {
                    return Ok(id);
                }
            } else if attempt >= 6 {
                return Err("omp did not record the side question".into());
            }
            self.reload_btw();
            std::thread::sleep(Duration::from_millis(150));
        }
        Err("omp did not record the side question".into())
    }

    /// 追问：参考版 #askFollowUp 的步骤——先让开自动关掉的弹窗 / 没写完的追问框，再打开历史、选中话题、
    /// 点 follow-up 填字发送，等新的一问出现且追问框收起。只依赖会话里的真实话题 id。
    fn follow_up_btw(
        &self,
        session: &Arc<TspSession>,
        sf: &str,
        composer_id: &str,
        record_id: &str,
        question: &str,
    ) -> Result<String, String> {
        let probe_view =
            |session: &Arc<TspSession>| -> Result<Option<crate::tsp::btw::BtwView>, String> {
                session.probe(|doc| crate::tsp::btw::find_btw_view(doc))
            };
        let mut view = probe_view(session)?;
        let closed = self.btw_closed_overlay.lock().clone();
        if view
            .as_ref()
            .is_some_and(|view| closed.as_deref() == Some(view.overlay_id.as_str()))
        {
            // 上一问收尾时 sync 已经发过 close，omp 还没撤掉弹窗：等它撤掉再开历史。
            session.wait_for(
                |doc| crate::tsp::btw::find_btw_view(doc).is_none().then_some(()),
                Duration::from_secs(6),
                "omp did not close the side-question window",
            )?;
            view = None;
        }
        if let Some(current) = view.as_ref() {
            if current.composer.is_some() {
                let discard = current
                    .buttons
                    .get("discard")
                    .cloned()
                    .ok_or_else(|| "omp's follow-up box has no discard button".to_string())?;
                session.send_event(json!({
                    "ev": "action", "sf": current.sf, "id": discard, "act": "discard",
                }));
                session.wait_for(
                    |doc| {
                        crate::tsp::btw::find_btw_view(doc)
                            .is_some_and(|view| view.composer.is_none())
                            .then_some(())
                    },
                    Duration::from_secs(6),
                    "omp did not close the follow-up box",
                )?;
                view = probe_view(session)?;
            }
        }
        if view.is_none() {
            session
                .send_event(json!({ "ev": "send", "sf": sf, "id": composer_id, "text": "/btw" }));
            session.wait_for(
                |doc| crate::tsp::btw::find_btw_view(doc),
                Duration::from_secs(8),
                "omp did not open the side-question history",
            )?;
            view = probe_view(session)?;
        }
        let mut view = view.ok_or_else(|| "the /btw panel closed".to_string())?;
        let current_id = view
            .list
            .as_ref()
            .and_then(|list| list.selected.clone())
            .or_else(|| {
                let first = view.turns.first()?;
                let wanted = normalize_question(&first.question);
                self.btw_records
                    .lock()
                    .iter()
                    .filter(|record| btw_question(record) == wanted)
                    .max_by_key(|record| btw_created_at(record))
                    .map(|record| btw_id(record).to_string())
            });
        if current_id.as_deref() != Some(record_id) {
            let list = view
                .list
                .as_ref()
                .ok_or_else(|| "the /btw history has no list".to_string())?;
            let item = list
                .items
                .iter()
                .find(|item| item.record_id == record_id)
                .ok_or_else(|| format!("Unknown /btw topic: {record_id}"))?;
            session.send_event(json!({
                "ev": "select", "sf": view.sf, "id": list.id, "item": item.node_id,
            }));
            let wanted = record_id.to_string();
            session.wait_for(
                move |doc| {
                    crate::tsp::btw::find_btw_view(doc)
                        .is_some_and(|view| {
                            view.list.and_then(|list| list.selected).as_deref()
                                == Some(wanted.as_str())
                        })
                        .then_some(())
                },
                Duration::from_secs(6),
                "the /btw topic could not be selected",
            )?;
            view = probe_view(session)?.ok_or_else(|| "the /btw panel closed".to_string())?;
        }
        let follow = view
            .buttons
            .get("follow-up")
            .cloned()
            .ok_or_else(|| "omp offers no follow-up on this topic".to_string())?;
        session.send_event(json!({
            "ev": "action", "sf": view.sf, "id": follow, "act": "follow-up",
        }));
        session.wait_for(
            |doc| {
                crate::tsp::btw::find_btw_view(doc)
                    .and_then(|view| view.composer.map(|composer| composer.0))
            },
            Duration::from_secs(6),
            "omp did not open the follow-up box",
        )?;
        let view = probe_view(session)?.ok_or_else(|| "the /btw panel closed".to_string())?;
        let turns_before = view.turns.len();
        let (input, _) = view
            .composer
            .clone()
            .ok_or_else(|| "omp's follow-up box is gone".to_string())?;
        session.send_event(json!({
            "ev": "edit", "sf": view.sf, "id": input,
            "from": 0, "to": 0, "text": question,
            "cursor": question.encode_utf16().count(), "len": 0,
        }));
        let wanted = question.to_string();
        session.wait_for(
            move |doc| {
                crate::tsp::btw::find_btw_view(doc)
                    .and_then(|view| view.composer)
                    .is_some_and(|(_, text)| text.trim() == wanted.trim())
                    .then_some(())
            },
            Duration::from_secs(6),
            "omp did not take the follow-up text",
        )?;
        let view = probe_view(session)?.ok_or_else(|| "the /btw panel closed".to_string())?;
        let send = view
            .buttons
            .get("send")
            .cloned()
            .ok_or_else(|| "omp's follow-up box has no send button".to_string())?;
        session.send_event(json!({
            "ev": "action", "sf": view.sf, "id": send, "act": "send",
        }));
        let wanted = question.to_string();
        session.wait_for(
            move |doc| {
                let Some(view) = crate::tsp::btw::find_btw_view(doc) else {
                    return None;
                };
                (view.turns.len() > turns_before
                    && view.turns.last().is_some_and(|turn| {
                        turn.kind == "followUp"
                            && normalize_question(&turn.question) == normalize_question(&wanted)
                    })
                    && view.composer.is_none())
                .then_some(())
            },
            Duration::from_secs(8),
            "omp did not start the follow-up",
        )?;
        Ok(record_id.to_string())
    }

    /// 把会话换成面板给这一问选的模型（调用方已持有 ui_lock）。和会话当前一致时什么都不做；
    /// 返回换回时要用的存档号（会话还没有明确模型、没有可换回的原值时是 None，问完就用选的这个）。
    fn switch_btw_model_locked(
        self: &Arc<Self>,
        choice: &BtwAskModel,
    ) -> Result<Option<u64>, String> {
        let current = self.current_model_key();
        let current_level = self
            .composer
            .lock()
            .as_ref()
            .and_then(|info| info.effort.clone());
        if !btw_switch_needed(choice, current.as_ref(), current_level.as_deref()) {
            return Ok(None);
        }
        let target = (choice.provider.clone(), choice.model_id.clone());
        self.switch_model_locked(&target, choice.thinking_level.as_deref())?;
        let Some(original_model) = current else {
            // 全新会话、omp 用配置默认：没有可换回的原值，问完就用选的这个。
            return Ok(None);
        };
        let restore = self.btw_restore_seq.fetch_add(1, Ordering::SeqCst) + 1;
        *self.btw_restore.lock() = Some(BtwModelRestore {
            id: restore,
            original_model,
            original_thinking: current_level,
            temporary: target,
        });
        Ok(Some(restore))
    }

    /// 换会话模型 + 档位（调用方已持有 ui_lock）：和 `set_model` / `set_thinking_level` 一样把选择写回任务记录。
    /// 模型没变（只换档位）时不动模型选择器；档位换不过去不算失败（omp 用这个模型的默认档位）。
    fn switch_model_locked(
        self: &Arc<Self>,
        model: &(String, String),
        level: Option<&str>,
    ) -> Result<(), String> {
        let mut patch = json!({});
        if self.current_model_key().as_ref() != Some(model) {
            self.commands().set_model(&model.0, &model.1)?;
            patch["model"] = json!({ "provider": model.0, "modelId": model.1 });
        }
        if let Some(level) = level {
            match self.commands().set_thinking_level(level) {
                Ok(()) => {
                    let effective = self
                        .composer
                        .lock()
                        .as_ref()
                        .and_then(|info| info.effort.clone())
                        .unwrap_or_else(|| level.to_string());
                    patch["thinkingLevel"] = json!(effective);
                }
                Err(error) => log::warn!(
                    "task {} switching the thinking level to {level} failed: {error}",
                    self.id
                ),
            }
        }
        if patch.as_object().is_some_and(|fields| fields.is_empty()) {
            return Ok(());
        }
        if let Ok(record) = self.host.persist(&self.id, patch) {
            *self.record.lock() = record;
            self.publish();
        }
        Ok(())
    }

    /// 换回会话原来的模型和档位（调用方已持有 ui_lock）。只有当前模型还是我们换上去的临时模型才换：
    /// 用户自己改过就尊重他的选择。`id` 给了只处理那一次换（新的提问已经顶掉它就什么都不做）。
    fn settle_btw_restore_locked(self: &Arc<Self>, id: Option<u64>) -> bool {
        let pending = {
            let mut slot = self.btw_restore.lock();
            match slot.as_ref() {
                Some(pending) if id.is_none_or(|wanted| wanted == pending.id) => slot.take(),
                _ => None,
            }
        };
        let Some(pending) = pending else {
            return false;
        };
        if self.current_model_key().as_ref() != Some(&pending.temporary) {
            return false;
        }
        // 会话还在就经 omp 换回去；不在了至少把记录改回原值，别让下次 `--resume` 用临时模型。
        let switched = self.session.lock().is_some()
            && self
                .switch_model_locked(
                    &pending.original_model,
                    pending.original_thinking.as_deref(),
                )
                .is_ok();
        if !switched {
            let mut patch = json!({
                "model": { "provider": pending.original_model.0, "modelId": pending.original_model.1 }
            });
            if let Some(level) = pending.original_thinking.as_deref() {
                patch["thinkingLevel"] = json!(level);
            }
            if let Ok(record) = self.host.persist(&self.id, patch) {
                *self.record.lock() = record;
                self.publish();
            }
        }
        switched
    }

    /// 提问跑完后换回：起一个线程轮询记录状态，等它不再是 running（答完、取消、出错都算）再换回。
    fn spawn_btw_restore_watch(self: &Arc<Self>, restore: u64) {
        let runner = Arc::clone(self);
        let name = format!("btw-restore-{}", self.id);
        if let Err(error) = std::thread::Builder::new()
            .name(name)
            .spawn(move || runner.watch_btw_restore(restore))
        {
            log::warn!(
                "task {} spawning the /btw model restore failed: {error}",
                self.id
            );
        }
    }

    fn watch_btw_restore(self: Arc<Self>, restore: u64) {
        let started = Instant::now();
        let mut saw_running = false;
        loop {
            {
                let slot = self.btw_restore.lock();
                if slot.as_ref().map(|pending| pending.id) != Some(restore) {
                    // 已经被别的路径处理（下一次提问先换回、用户自己改了模型、会话关了兜底）。
                    return;
                }
            }
            // 进程没了就当提问已经结束：兜底只把记录改回原值。
            let running = self.session.lock().is_some()
                && self.btw_records.lock().iter().any(btw_record_running);
            if running {
                saw_running = true;
            } else if saw_running
                || started.elapsed() >= Duration::from_millis(BTW_RESTORE_GRACE_MS)
            {
                break;
            }
            if started.elapsed() >= Duration::from_secs(BTW_RESTORE_GIVE_UP_SECS) {
                // 提问卡死太久：放弃换回（真换回会把还在跑的提问打断），下次提问时兜底。
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let _guard = self.ui_lock.lock();
        self.settle_btw_restore_locked(Some(restore));
    }

    /// 会话当前的模型：刚手选的键（omp 已确认）优先，其次会话文件里读到的，最后任务记录里的。
    fn current_model_key(&self) -> Option<(String, String)> {
        self.chosen_key
            .lock()
            .clone()
            .or_else(|| self.session_model.lock().clone())
            .or_else(|| {
                self.record
                    .lock()
                    .model
                    .as_ref()
                    .map(|model| (model.provider.clone(), model.model_id.clone()))
            })
    }

    pub fn cancel_btw(&self, record_id: Option<&str>) -> Result<bool, String> {
        let _lock = self.ui_lock.lock();
        let _driving = BtwDriving::new(&self.btw_driving);
        let session = self.session.lock().clone();
        let Some(session) = session else {
            return Ok(false);
        };
        let Some(doc) = session.probe(|doc| Some(doc.clone())).ok().flatten() else {
            return Ok(false);
        };
        let wanted = match record_id {
            Some(id) => self
                .btw_records
                .lock()
                .iter()
                .find(|record| record.get("id").and_then(Value::as_str) == Some(id))
                .and_then(|record| record.get("question"))
                .and_then(Value::as_str)
                .map(normalize_question)
                .or_else(|| {
                    // 旧的内存记录可能已经换成磁盘 ID：按传入 ID 找不到时不能取消别的话题。
                    None
                }),
            None => None,
        };
        let view = crate::tsp::btw::find_btw_view(&doc);
        if let Some(view) = &view {
            let matches = wanted.as_ref().is_none_or(|wanted| {
                view.turns
                    .first()
                    .is_some_and(|turn| &normalize_question(&turn.question) == wanted)
            });
            if matches && crate::tsp::btw::btw_view_running(view) {
                if let Some(id) = view.buttons.get("stop") {
                    session.send_event(
                        json!({ "ev": "action", "sf": view.sf, "id": id, "act": "stop" }),
                    );
                    let sf = view.sf.clone();
                    let overlay = view.overlay_id.clone();
                    let _ = session.wait_for(
                        move |doc| {
                            let view = crate::tsp::btw::find_btw_view(doc)?;
                            (view.overlay_id != overlay
                                || !crate::tsp::btw::btw_view_running(&view))
                            .then_some(())
                        },
                        Duration::from_secs(6),
                        "omp did not stop the /btw answer",
                    );
                    let _ = (sf, record_id);
                    return Ok(true);
                }
            }
        }
        if matches!(record_id, Some(_)) && wanted.is_none() {
            // 传入的 ID 不属于任何已知话题：拒绝，而不是停掉当前正在跑的那个。
            return Ok(false);
        }
        let notes = crate::tsp::btw::find_btw_notes(&doc);
        if let Some(note) = notes.iter().find(|note| {
            note.turns.iter().any(|turn| turn.status == "running")
                && wanted.as_ref().is_none_or(|wanted| {
                    note.turns
                        .first()
                        .is_some_and(|turn| &normalize_question(&turn.question) == wanted)
                })
        }) {
            session.send_event(json!({
                "ev": "action", "sf": note.sf, "id": note.id, "act": crate::tsp::btw::NOTE_STOP_ACT,
            }));
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod real_omp_tests {
    use super::*;
    use crate::tasks::registry::{ModelKey, Project, TaskRecord};
    use crate::tsp::session::LaunchSpec;
    use serde_json::Map;

    struct Host {
        record: Mutex<TaskRecord>,
        state: Mutex<Value>,
        batches: AtomicU64,
    }

    impl RunnerHost for Host {
        fn persist(&self, _id: &str, _patch: Value) -> Result<TaskRecord, String> {
            Ok(self.record.lock().clone())
        }
        fn is_foreground(&self, _id: &str) -> bool {
            true
        }
        fn on_state(&self, state: Value) {
            *self.state.lock() = state;
        }
        fn on_batch(&self, _batch: Value) {
            self.batches.fetch_add(1, Ordering::SeqCst);
        }
        fn on_btw(&self, _payload: Value) {}
        fn on_notice(&self, _notice: Value) {}
        fn on_composer_prefill(&self, _draft: Value) {}
        fn build_launch(
            &self,
            _record: &TaskRecord,
            project: &Project,
        ) -> Result<LaunchSpec, String> {
            let omp = crate::omp::find_omp_on_path()
                .map_err(|_| "omp on PATH is a script launcher".to_string())?
                .ok_or_else(|| "omp was not found on PATH".to_string())?;
            let mut env: HashMap<String, String> = std::env::vars().collect();
            env.insert("TERM_PROGRAM".into(), "tern".into());
            env.insert("TERM".into(), "xterm-256color".into());
            env.insert("COLORTERM".into(), "truecolor".into());
            Ok(LaunchSpec {
                command: omp,
                args: vec!["--model".into(), "local/deepseek-v4.1-flash".into()],
                cwd: project.path.clone(),
                env,
            })
        }
        fn model_catalog(&self, _refresh: bool) -> Vec<Value> {
            Vec::new()
        }
        fn new_task_defaults(&self, _project: &Project) -> Option<NewTaskDefaults> {
            None
        }
        fn assert_can_start(&self) -> Result<(), String> {
            Ok(())
        }
        fn appearance(&self) -> (bool, bool) {
            (true, false)
        }
    }

    #[test]
    fn btw_disk_merge_replaces_live_ids_and_keeps_running_mirrors() {
        let mirror = vec![
            json!({"id":"live:1","question":"q1","answer":"a1","status":"running","createdAt":1000,"updatedAt":1000}),
            json!({"id":"real-2","question":"q2","answer":"a2","status":"complete","createdAt":2000,"updatedAt":2000}),
        ];
        let disk = vec![
            json!({"id":"disk-1","question":"q1","answer":"","status":"complete","createdAt":1000,"updatedAt":1200,"leafId":"leaf"}),
            json!({"id":"disk-3","question":"q3","answer":"a3","status":"running","createdAt":3000,"updatedAt":3000}),
        ];
        let (records, remap) = merge_btw_disk(&mirror, &disk);
        assert_eq!(remap.get("live:1").map(String::as_str), Some("disk-1"));
        let q1 = records
            .iter()
            .find(|record| btw_question(record) == "q1")
            .expect("q1");
        assert_eq!(btw_id(q1), "disk-1");
        // 镜像里还在回答：保留镜像的答案和状态，只借磁盘的 createdAt / leafId。
        assert_eq!(q1["status"], "running");
        assert_eq!(q1["answer"], "a1");
        assert_eq!(q1["leafId"], "leaf");
        // 磁盘独有的 running：写它的进程已经不在。
        assert_eq!(
            records
                .iter()
                .find(|record| btw_question(record) == "q3")
                .expect("q3")["status"],
            "interrupted"
        );
        assert!(records.iter().any(|record| btw_id(record) == "real-2"));
        assert_eq!(btw_question(&records[0]), "q3");
    }

    /// 真实 omp 的探针跑法：临时目录里起一个任务（启动参数钉在 DeepSeek 的小模型上），先发一条小 prompt 等它跑完。
    /// 调用方跑完记得 `close()` + 删目录。
    fn real_omp_runner() -> (Arc<TspRunner>, Arc<Host>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("omp-studio-real-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = Project {
            id: "p1".into(),
            path: dir.to_string_lossy().into_owned(),
            name: "probe".into(),
            hidden: false,
            extra: Map::new(),
        };
        let record = TaskRecord {
            id: "t1".into(),
            project_id: "p1".into(),
            session_file: None,
            title: String::new(),
            created_at: 0,
            updated_at: 0,
            archived: false,
            model: Some(ModelKey {
                provider: "local".into(),
                model_id: "deepseek-v4.1-flash".into(),
            }),
            thinking_level: None,
            auto_compact_threshold: None,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            fork_from: None,
            cwd: None,
            left_session_files: None,
            extra: Map::new(),
        };
        let host = Arc::new(Host {
            record: Mutex::new(record.clone()),
            state: Mutex::new(Value::Null),
            batches: AtomicU64::new(0),
        });
        let runner = TspRunner::new(record, project, host.clone());
        runner.start().expect("start omp");
        runner
            .send_prompt("Reply with exactly the word: pong".into(), "steer")
            .expect("send prompt");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let state = host.state.lock().clone();
            if state.get("status").and_then(Value::as_str) == Some("idle")
                && state
                    .get("lastTurn")
                    .and_then(|turn| turn.get("status"))
                    .and_then(Value::as_str)
                    == Some("completed")
            {
                break;
            }
            assert!(Instant::now() < deadline, "prompt did not finish: {state}");
            std::thread::sleep(Duration::from_millis(200));
        }
        (runner, host, dir)
    }

    #[test]
    fn completes_a_prompt_and_btw_with_real_omp() {
        if std::env::var("STUDIO_REAL_OMP").as_deref() != Ok("1") {
            return;
        }
        let (runner, _host, dir) = real_omp_runner();
        let id = runner
            .ask_btw("Reply with exactly the word: ping", None, None)
            .expect("ask btw");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let records = runner.btw_records();
            if records.iter().any(|record| {
                record.get("id").and_then(Value::as_str) == Some(id.as_str())
                    && record.get("status").and_then(Value::as_str) == Some("complete")
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "btw did not finish: {records:?}");
            std::thread::sleep(Duration::from_millis(200));
        }
        assert!(
            !id.starts_with("live:"),
            "ask_btw should return the disk id, got {id}"
        );
        let follow = runner
            .ask_btw("Reply with exactly the word: pong", Some(&id), None)
            .expect("follow-up btw");
        assert_eq!(follow, id);
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let records = runner.btw_records();
            let done = records
                .iter()
                .find(|record| record.get("id").and_then(Value::as_str) == Some(id.as_str()))
                .is_some_and(|record| {
                    record
                        .get("followUps")
                        .and_then(Value::as_array)
                        .and_then(|turns| turns.last())
                        .is_some_and(|turn| {
                            turn.get("status").and_then(Value::as_str) == Some("complete")
                        })
                });
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "btw follow-up did not finish: {records:?}"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        runner.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 面板给这一问选了别的模型：问之前换过去，问完（答完、出错、取消）换回会话原来的。
    #[test]
    fn btw_model_choice_switches_and_restores_with_real_omp() {
        if std::env::var("STUDIO_REAL_OMP").as_deref() != Ok("1") {
            return;
        }
        let (runner, _host, dir) = real_omp_runner();
        let original = runner.current_model_key().expect("the session model");
        let choice = BtwAskModel {
            provider: "local".into(),
            model_id: "deepseek-v4.1-flash-1017".into(),
            thinking_level: Some("low".into()),
        };
        let chosen = (choice.provider.clone(), choice.model_id.clone());
        assert_ne!(chosen, original);
        runner
            .ask_btw("Reply with exactly the word: ping", None, Some(&choice))
            .expect("ask btw with a model choice");
        // 提问刚跑起来：会话就是面板选的模型（答完会换回原来的）。
        assert_eq!(runner.current_model_key(), Some(chosen.clone()));
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if runner.current_model_key() == Some(original.clone()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the session model was not restored: {:?}",
                runner.current_model_key()
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        runner.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 旁路提问的上下文：问的是"提问那一刻"的主会话（不是第一问时的快照）。
    /// 第一问只见过 APPLE；主会话再说一句 BANANA 之后，第二问必须看到 BANANA。
    #[test]
    fn btw_sees_the_live_main_session_with_real_omp() {
        if std::env::var("STUDIO_REAL_OMP").as_deref() != Ok("1") {
            return;
        }
        let (runner, host, dir) = real_omp_runner();
        // 上一次收尾的时刻：`send_prompt` 之后要等一个"更新的"收尾，不然会拿上一次的状态当这一轮跑完。
        let last_ended = |host: &Arc<Host>| {
            host.state
                .lock()
                .get("lastTurn")
                .and_then(|turn| turn.get("endedAt"))
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        let wait_prompt = |host: &Arc<Host>, after: i64| {
            let deadline = Instant::now() + Duration::from_secs(120);
            loop {
                let state = host.state.lock().clone();
                let ended = state
                    .get("lastTurn")
                    .and_then(|turn| turn.get("endedAt"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if ended > after
                    && state.get("status").and_then(Value::as_str) == Some("idle")
                    && state
                        .get("lastTurn")
                        .and_then(|turn| turn.get("status"))
                        .and_then(Value::as_str)
                        == Some("completed")
                {
                    return;
                }
                assert!(Instant::now() < deadline, "prompt did not finish: {state}");
                std::thread::sleep(Duration::from_millis(200));
            }
        };
        let wait_btw = |runner: &Arc<TspRunner>, id: &str| -> String {
            let deadline = Instant::now() + Duration::from_secs(120);
            loop {
                let records = runner.btw_records();
                if let Some(record) = records
                    .iter()
                    .find(|record| btw_id(record) == id)
                    .filter(|record| !btw_record_running(record))
                {
                    return record
                        .get("answer")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                }
                assert!(Instant::now() < deadline, "btw did not finish: {records:?}");
                std::thread::sleep(Duration::from_millis(200));
            }
        };
        // 主会话的第一句：只有 APPLE。
        let before = last_ended(&host);
        runner
            .send_prompt(
                "Remember the word: APPLE. Reply with exactly: ok".into(),
                "steer",
            )
            .expect("send prompt");
        wait_prompt(&host, before);
        let id = runner
            .ask_btw(
                "Quote the most recent user message verbatim, wrapped in <q></q> tags.",
                None,
                None,
            )
            .expect("ask btw");
        let answer = wait_btw(&runner, &id);
        assert!(
            answer.to_uppercase().contains("APPLE"),
            "the side question did not see the main session: {answer}"
        );
        // 主会话再说一句 BANANA：第二问看到的是当下的会话，不是第一问时的快照。
        let before = last_ended(&host);
        runner
            .send_prompt(
                "Now remember the word: BANANA. Reply with exactly: ok".into(),
                "steer",
            )
            .expect("send prompt");
        wait_prompt(&host, before);
        let id = runner
            .ask_btw(
                "What is the most recent user message in this conversation? Quote it verbatim, wrapped in <q></q> tags.",
                None,
                None,
            )
            .expect("ask btw");
        let answer = wait_btw(&runner, &id);
        assert!(
            answer.to_uppercase().contains("BANANA"),
            "the side question did not see the newest main-session message: {answer}"
        );
        runner.close();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl TspRunner {
    /// omp 自己往输入框里写了东西（Ctrl+R 历史、取回排队消息、预填）：搬到 studio 的输入框并清空 omp 那边。
    /// 读/清要等 omp 确认，不能在会话回调线程里同步做：起一个线程；期间 `taking_editor` 挡住重复触发。
    fn sync_editor_prefill(self: &Arc<Self>, doc: &crate::tsp::document::TspDocument) {
        if self.btw_driving.load(Ordering::SeqCst) {
            return;
        }
        if self.editor_claims.load(Ordering::SeqCst) > 0
            || self.taking_editor.load(Ordering::SeqCst)
        {
            return;
        }
        if foreign_editor_text(doc).is_none() {
            return;
        }
        self.take_editor_prefill();
    }

    /// 最后一个界面操作放开输入框后立刻检查（参考版 `#releaseEditor` → `#syncEditorText`）：
    /// 操作期间 omp 放进来的预填（如 `/plan`）之后不会再有一次文档变化来触发，不能留到下一次。
    fn sync_editor_prefill_now(self: &Arc<Self>) {
        if self.btw_driving.load(Ordering::SeqCst) {
            return;
        }
        if self.editor_claims.load(Ordering::SeqCst) > 0
            || self.taking_editor.load(Ordering::SeqCst)
        {
            return;
        }
        let Some(session) = self.session.lock().clone() else {
            return;
        };
        let Ok(has_text) = session.probe(|doc| foreign_editor_text(doc).is_some()) else {
            return;
        };
        if !has_text {
            return;
        }
        self.take_editor_prefill();
    }

    fn take_editor_prefill(self: &Arc<Self>) {
        let Some(session) = self.session.lock().clone() else {
            return;
        };
        if self
            .taking_editor
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let runner = Arc::clone(self);
        let claim_follow_up = {
            let mut pending = self.queue_edit_pending.lock();
            pending
                .take()
                .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
        };
        std::thread::spawn(move || {
            let _taking = TakingEditorReset(&runner.taking_editor);
            let result = runner.take_editor_text(&session, claim_follow_up);
            match result {
                Ok(Some(draft)) => {
                    if runner
                        .session
                        .lock()
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &session))
                    {
                        runner
                            .host
                            .on_composer_prefill(json!({ "taskId": runner.id, "draft": draft }));
                    }
                }
                Ok(None) => {}
                Err(error) => log::warn!(
                    "task {} moving omp's input box text failed: {error}",
                    runner.id
                ),
            }
        });
    }

    /// 进程退出 / 新进程：把还在跑的一问记成 interrupted，清掉已关闭弹窗的记录。
    fn reset_btw(&self) {
        *self.btw_closed_overlay.lock() = None;
        self.btw_note_records.lock().clear();
        let now = now_ms();
        let mut changed = false;
        let records = {
            let mut records = self.btw_records.lock();
            for record in records.iter_mut() {
                if record.get("status").and_then(Value::as_str) == Some("running") {
                    record["status"] = json!("interrupted");
                    record["updatedAt"] = json!(now);
                    changed = true;
                }
                if let Some(last) = record
                    .get_mut("followUps")
                    .and_then(Value::as_array_mut)
                    .and_then(|turns| turns.last_mut())
                {
                    if last.get("status").and_then(Value::as_str) == Some("running") {
                        last["status"] = json!("interrupted");
                        last["updatedAt"] = json!(now);
                        changed = true;
                    }
                }
            }
            records.clone()
        };
        if changed {
            self.host.on_btw(json!({
                "taskId": self.id,
                "event": { "type": "records", "records": records },
            }));
        }
    }

    /// 把会话旁的 btw-history 并进镜像（临时 id 换真 id）；有变化整份推给渲染进程。返回 live → 真 id。
    fn reload_btw(&self) -> HashMap<String, String> {
        let Some(file) = self.current_session_file() else {
            return HashMap::new();
        };
        let disk = crate::tsp::btw_history::read_history(&file);
        let (records, remap, changed) = {
            let mut mirror = self.btw_records.lock();
            let (records, remap) = merge_btw_disk(&mirror, &disk);
            let changed = *mirror != records;
            if changed {
                *mirror = records.clone();
            }
            (records, remap, changed)
        };
        if changed {
            self.host.on_btw(json!({
                "taskId": self.id,
                "event": { "type": "records", "records": records },
            }));
        }
        // 绑定里的临时 id 换成磁盘真 id（参考版 #reload）。
        if !remap.is_empty() {
            let mut bindings = self.btw_note_records.lock();
            for (id, _) in bindings.values_mut() {
                if let Some(real) = remap.get(id) {
                    *id = real.clone();
                }
            }
        }
        remap
    }

    /// 面板打开 / 主进程快照：先并磁盘，再给整份记录。
    pub fn btw_history(&self) -> Vec<Value> {
        self.reload_btw();
        self.btw_records()
    }
}

const BTW_CLOCK_SKEW_MS: i64 = 10_000;

fn btw_id(record: &Value) -> &str {
    record.get("id").and_then(Value::as_str).unwrap_or_default()
}

fn btw_question(record: &Value) -> String {
    record
        .get("question")
        .and_then(Value::as_str)
        .map(normalize_question)
        .unwrap_or_default()
}

fn btw_created_at(record: &Value) -> i64 {
    record
        .get("createdAt")
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_f64().map(|number| number as i64))
        })
        .unwrap_or(0)
}

fn btw_turn_count(record: &Value) -> usize {
    1 + record
        .get("followUps")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0)
}

fn btw_latest_status(record: &Value) -> Option<&str> {
    record
        .get("followUps")
        .and_then(Value::as_array)
        .and_then(|turns| turns.last())
        .unwrap_or(record)
        .get("status")
        .and_then(Value::as_str)
}

fn upsert_btw_record(
    records: &mut Vec<Value>,
    positions: &mut HashMap<String, usize>,
    id: String,
    record: Value,
) {
    match positions.get(&id) {
        Some(&index) => records[index] = record,
        None => {
            positions.insert(id, records.len());
            records.push(record);
        }
    }
}

/// 磁盘记录并进镜像（参考版 mergeBtwDisk）：临时 id 按第一问 + 创建时间换成磁盘 id；镜像里最新一问还在跑或比磁盘新时
/// 以镜像为准，只借磁盘的 createdAt / leafId；磁盘多一问以磁盘为准；磁盘独有的 running 视为写它的进程已退出。
/// 返回 live id → 真 id 的映射。
fn merge_btw_disk(mirror: &[Value], disk: &[Value]) -> (Vec<Value>, HashMap<String, String>) {
    let mirror_ids: HashSet<&str> = mirror.iter().map(btw_id).collect();
    let mut remap = HashMap::new();
    let mut claimed: HashSet<String> = HashSet::new();
    for record in mirror
        .iter()
        .filter(|record| btw_id(record).starts_with("live:"))
    {
        let wanted = btw_question(record);
        let created = btw_created_at(record);
        if let Some(hit) = disk.iter().find(|candidate| {
            !mirror_ids.contains(btw_id(candidate))
                && !claimed.contains(btw_id(candidate))
                && btw_question(candidate) == wanted
                && btw_created_at(candidate) >= created - BTW_CLOCK_SKEW_MS
        }) {
            remap.insert(btw_id(record).to_string(), btw_id(hit).to_string());
            claimed.insert(btw_id(hit).to_string());
        }
    }
    let mut records: Vec<Value> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for record in mirror {
        let id = remap
            .get(btw_id(record))
            .cloned()
            .unwrap_or_else(|| btw_id(record).to_string());
        let Some(on_disk) = disk.iter().find(|candidate| btw_id(candidate) == id) else {
            let mut record = record.clone();
            record["id"] = json!(id);
            upsert_btw_record(&mut records, &mut positions, id, record);
            continue;
        };
        let mirror_turns = btw_turn_count(record);
        let disk_turns = btw_turn_count(on_disk);
        let merged = if disk_turns > mirror_turns {
            on_disk.clone()
        } else if disk_turns < mirror_turns
            || btw_latest_status(record) == Some("running")
            || btw_latest_status(on_disk) == Some("running")
        {
            let mut merged = record.clone();
            merged["id"] = json!(id);
            merged["createdAt"] = on_disk.get("createdAt").cloned().unwrap_or(Value::Null);
            merged["leafId"] = on_disk.get("leafId").cloned().unwrap_or(Value::Null);
            merged
        } else {
            on_disk.clone()
        };
        upsert_btw_record(&mut records, &mut positions, id, merged);
    }
    for record in disk {
        let id = btw_id(record).to_string();
        if positions.contains_key(&id) {
            continue;
        }
        let mut record = record.clone();
        crate::tsp::btw_history::interrupt_running(&mut record);
        upsert_btw_record(&mut records, &mut positions, id, record);
    }
    records.sort_by_key(|record| std::cmp::Reverse(btw_created_at(record)));
    records.truncate(50);
    (records, remap)
}

/// 便签（omp 19 的新问题）对应的话题 id（参考版 `#syncNote`）：绑定过且第一问没变就用绑定；没绑定过的
/// 按第一问的文字在镜像里找，但只认"同问题的记录恰好一条"。提问期间新出现的便签由 `ask_btw` 绑定，
/// 这里不猜——同一个问题问第二次时，按文字会认成上一次的话题、把它盖成"回答中"。认不出就不读，等磁盘对齐。
fn resolve_btw_note_id(
    bound: Option<&(String, String)>,
    wanted: &str,
    driving: bool,
    records: &[Value],
) -> Option<String> {
    if let Some((id, question)) = bound {
        if question == wanted {
            return Some(id.clone());
        }
    }
    if driving {
        return None;
    }
    let mut matches = records
        .iter()
        .filter(|record| btw_question(record) == wanted)
        .map(|record| btw_id(record).to_string());
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

fn btw_running(records: &[Value]) -> bool {
    records.iter().any(btw_record_running)
}

/// 停止前让开旁路提问弹窗的宿主实现（用会话自己的探测和等待）。
struct RunnerBtwYield<'a> {
    runner: &'a TspRunner,
    session: &'a Arc<TspSession>,
}

impl crate::tsp::btw::BtwYieldHost for RunnerBtwYield<'_> {
    fn document(&self) -> Option<TspDocument> {
        self.session.probe(|doc| Some(doc.clone())).ok().flatten()
    }

    fn send_event(&self, event: Value) {
        self.session.send_event(event);
    }

    fn await_btw(
        &self,
        wait: crate::tsp::btw::BtwWait,
        timeout: Duration,
        message: &str,
    ) -> Result<(), String> {
        self.session.wait_for(
            move |doc| {
                let view = crate::tsp::btw::find_btw_view(doc);
                let ready = match wait {
                    crate::tsp::btw::BtwWait::FollowUpClosed => {
                        view.as_ref().is_none_or(|view| view.composer.is_none())
                    }
                    crate::tsp::btw::BtwWait::NotRunning => view
                        .as_ref()
                        .is_none_or(|view| !crate::tsp::btw::btw_view_running(view)),
                    crate::tsp::btw::BtwWait::Closed => view.is_none(),
                };
                ready.then_some(())
            },
            timeout,
            message,
        )
    }

    fn closed_overlay(&self) -> Option<String> {
        self.runner.btw_closed_overlay.lock().clone()
    }

    fn set_closed_overlay(&self, overlay: Option<String>) {
        *self.runner.btw_closed_overlay.lock() = overlay;
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    use crate::tasks::registry::ModelKey;

    struct Host;

    impl RunnerHost for Host {
        fn persist(&self, _id: &str, _patch: Value) -> Result<TaskRecord, String> {
            Err("persist is not used in these tests".into())
        }
        fn is_foreground(&self, _id: &str) -> bool {
            false
        }
        fn on_state(&self, _state: Value) {}
        fn on_batch(&self, _batch: Value) {}
        fn on_btw(&self, _payload: Value) {}
        fn on_notice(&self, _notice: Value) {}
        fn on_composer_prefill(&self, _draft: Value) {}
        fn build_launch(
            &self,
            _record: &TaskRecord,
            _project: &Project,
        ) -> Result<LaunchSpec, String> {
            Err("launch is not used in these tests".into())
        }
        fn model_catalog(&self, _refresh: bool) -> Vec<Value> {
            Vec::new()
        }
        fn assert_can_start(&self) -> Result<(), String> {
            Ok(())
        }
        fn appearance(&self) -> (bool, bool) {
            (true, false)
        }
    }

    /// 目录按 refresh 参数返回不同结果的假 Host：测选择器每次打开都现读。
    struct CatalogHost {
        initial: Vec<Value>,
        refreshed: Vec<Value>,
        refresh_calls: AtomicUsize,
    }

    impl RunnerHost for CatalogHost {
        fn persist(&self, _id: &str, _patch: Value) -> Result<TaskRecord, String> {
            Err("persist is not used in these tests".into())
        }
        fn is_foreground(&self, _id: &str) -> bool {
            false
        }
        fn on_state(&self, _state: Value) {}
        fn on_batch(&self, _batch: Value) {}
        fn on_btw(&self, _payload: Value) {}
        fn on_notice(&self, _notice: Value) {}
        fn on_composer_prefill(&self, _draft: Value) {}
        fn build_launch(
            &self,
            _record: &TaskRecord,
            _project: &Project,
        ) -> Result<LaunchSpec, String> {
            Err("launch is not used in these tests".into())
        }
        fn model_catalog(&self, refresh: bool) -> Vec<Value> {
            if refresh {
                self.refresh_calls.fetch_add(1, Ordering::SeqCst);
                self.refreshed.clone()
            } else {
                self.initial.clone()
            }
        }
        fn assert_can_start(&self) -> Result<(), String> {
            Ok(())
        }
        fn appearance(&self) -> (bool, bool) {
            (true, false)
        }
    }

    fn task_record(session_file: Option<String>) -> TaskRecord {
        TaskRecord {
            id: "task-1".into(),
            project_id: "project-1".into(),
            session_file,
            title: "title".into(),
            created_at: 1,
            updated_at: 2,
            archived: false,
            model: Some(ModelKey {
                provider: "deepseek".into(),
                model_id: "deepseek-v4-flash".into(),
            }),
            thinking_level: None,
            auto_compact_threshold: None,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            fork_from: None,
            cwd: None,
            left_session_files: None,
            extra: serde_json::Map::new(),
        }
    }

    fn project() -> Project {
        Project {
            id: "project-1".into(),
            path: "C:/project".into(),
            name: "project".into(),
            hidden: false,
            extra: serde_json::Map::new(),
        }
    }

    fn make_runner(session_file: Option<String>) -> Arc<TspRunner> {
        TspRunner::new(task_record(session_file), project(), Arc::new(Host))
    }

    /// 模型目录慢的机器：启动任务进程前不能同步等 `omp models --json`。
    struct SlowCatalogHost;
    impl RunnerHost for SlowCatalogHost {
        fn persist(&self, _id: &str, _patch: Value) -> Result<TaskRecord, String> {
            Err("persist is not used in these tests".into())
        }
        fn is_foreground(&self, _id: &str) -> bool {
            false
        }
        fn on_state(&self, _state: Value) {}
        fn on_batch(&self, _batch: Value) {}
        fn on_btw(&self, _payload: Value) {}
        fn on_notice(&self, _notice: Value) {}
        fn on_composer_prefill(&self, _draft: Value) {}
        fn build_launch(
            &self,
            _record: &TaskRecord,
            _project: &Project,
        ) -> Result<LaunchSpec, String> {
            Err("launch failed in this test".into())
        }
        fn model_catalog(&self, _refresh: bool) -> Vec<Value> {
            std::thread::sleep(Duration::from_millis(500));
            Vec::new()
        }
        fn assert_can_start(&self) -> Result<(), String> {
            Ok(())
        }
        fn appearance(&self) -> (bool, bool) {
            (true, false)
        }
    }

    #[test]
    fn start_does_not_wait_for_a_slow_model_catalog() {
        let runner = TspRunner::new(task_record(None), project(), Arc::new(SlowCatalogHost));
        let started = std::time::Instant::now();
        assert!(runner.start().is_err());
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(250),
            "task start waited for the model catalog: {elapsed:?}"
        );
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("omp-studio-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn follow_up_queue_edit_reclaims_original_images() {
        let runner = make_runner(None);
        let images = vec![("image/png".to_string(), "AAAA".to_string())];
        let text = "为什么 [Image #1, 1x1] 如题";
        runner
            .queued_follow_up_images
            .lock()
            .push(QueuedFollowUpImage {
                key: follow_up_image_key(text),
                draft: queued_follow_up_draft(text, &images),
            });
        let restored = runner
            .claim_queued_follow_up_image("=> 为什么 如题", json!({ "text": "=> 为什么 如题" }));
        assert_eq!(restored["text"], "为什么 [Image #1] 如题");
        assert_eq!(restored["images"][0]["mimeType"], "image/png");
        assert_eq!(restored["images"][0]["data"], "AAAA");
        // steer 自己的撤回草稿已经带图，不动它。
        let steer = json!({
            "text": "why [Image #1]",
            "images": [{ "mimeType": "image/png", "data": "BBBB" }],
        });
        assert_eq!(
            runner.claim_queued_follow_up_image("=> why", steer.clone()),
            steer
        );
        // 原稿认领一次就没了，不会重复补到别的文字上。
        let again = runner
            .claim_queued_follow_up_image("=> 为什么 如题", json!({ "text": "=> 为什么 如题" }));
        assert!(again.get("images").is_none());
        // 普通文字没有图片原稿可认领时，omp 的 `=> ` 排队前缀同样不进 studio 草稿。
        let restored =
            TspRunner::strip_restored_follow_up_marker(json!({ "text": "=> 为什么 如题" }));
        assert_eq!(restored["text"], "为什么 如题");
        let untouched = TspRunner::strip_restored_follow_up_marker(json!({ "text": "=>foo" }));
        assert_eq!(untouched["text"], "=>foo");
    }

    #[test]
    fn deferred_prompts_support_reorder_edit_and_remove() {
        let runner = make_runner(None);
        let first = runner
            .defer_prompt("first".into(), Vec::new(), None, None)
            .unwrap();
        let second = runner
            .defer_prompt(
                "second [Image #1]".into(),
                vec![("image/png".into(), "AAAA".into())],
                Some((
                    "local".into(),
                    "deepseek-v4.1-flash".into(),
                    "DeepSeek Flash".into(),
                )),
                Some("high".into()),
            )
            .unwrap();
        let state = runner.state_json();
        let prompts = state["deferredPrompts"].as_array().unwrap();
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["id"], json!(first));
        assert_eq!(prompts[0]["imageCount"], json!(0));
        assert_eq!(prompts[0]["model"], Value::Null);
        assert_eq!(prompts[0]["thinkingLevel"], Value::Null);
        assert_eq!(prompts[1]["id"], json!(second));
        assert_eq!(prompts[1]["imageCount"], json!(1));
        assert_eq!(prompts[1]["model"]["provider"], json!("local"));
        assert_eq!(prompts[1]["model"]["modelId"], json!("deepseek-v4.1-flash"));
        assert_eq!(prompts[1]["model"]["name"], json!("DeepSeek Flash"));
        assert_eq!(prompts[1]["thinkingLevel"], json!("high"));

        // 重排必须包含当前全部条目；重复 / 缺失 / 过期 id 都拒绝，原顺序不动。
        assert!(runner
            .reorder_deferred_prompts(&[first.clone(), first.clone()])
            .is_err());
        assert!(runner.reorder_deferred_prompts(&[first.clone()]).is_err());
        assert!(runner
            .reorder_deferred_prompts(&[first.clone(), "missing".into()])
            .is_err());
        runner
            .reorder_deferred_prompts(&[second.clone(), first.clone()])
            .unwrap();
        let state = runner.state_json();
        assert_eq!(state["deferredPrompts"][0]["id"], json!(second));

        let draft = runner.edit_deferred_prompt(&second).unwrap();
        assert_eq!(draft["text"], json!("second [Image #1]"));
        assert_eq!(draft["images"][0]["mimeType"], json!("image/png"));
        assert_eq!(draft["images"][0]["data"], json!("AAAA"));
        assert_eq!(draft["model"]["provider"], json!("local"));
        assert_eq!(draft["model"]["modelId"], json!("deepseek-v4.1-flash"));
        assert_eq!(draft["thinkingLevel"], json!("high"));
        let remaining = runner.state_json();
        assert_eq!(remaining["deferredPrompts"].as_array().unwrap().len(), 1);
        assert_eq!(remaining["deferredPrompts"][0]["id"], json!(first));

        runner.remove_deferred_prompt(&first).unwrap();
        assert!(runner.state_json()["deferredPrompts"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(runner.remove_deferred_prompt(&first).is_err());
        assert!(runner.edit_deferred_prompt(&first).is_err());
        runner.dispose();
    }

    #[test]
    fn deferred_prompts_gate_on_running_workflows() {
        let runner = make_runner(None);
        assert!(!runner.has_running_workflows());
        *runner.workflows.lock() = vec![json!({ "runId": "r1", "status": "pending" })];
        assert!(runner.has_running_workflows());
        *runner.workflows.lock() = vec![json!({ "runId": "r1", "status": "running" })];
        assert!(runner.has_running_workflows());
        *runner.workflows.lock() =
            vec![json!({ "runId": "r1", "status": "running", "owned": false })];
        assert!(!runner.has_running_workflows());
        for status in ["completed", "failed", "aborted", "paused"] {
            *runner.workflows.lock() = vec![json!({ "runId": "r1", "status": status })];
            assert!(!runner.has_running_workflows(), "{status}");
        }
        runner.dispose();
    }

    #[test]
    fn task_state_reports_the_current_session_file() {
        let runner = make_runner(Some("C:/sessions/current.jsonl".into()));
        assert_eq!(
            runner.state_json()["sessionFile"],
            json!("C:/sessions/current.jsonl")
        );
        assert_eq!(make_runner(None).state_json()["sessionFile"], Value::Null);
    }

    #[test]
    fn btw_ask_model_validates_the_panel_choice() {
        let value = json!({
            "key": { "provider": "local", "modelId": "deepseek-v4.1-flash" },
            "thinkingLevel": "high",
        });
        assert_eq!(
            BtwAskModel::from_value(&value),
            Ok(BtwAskModel {
                provider: "local".into(),
                model_id: "deepseek-v4.1-flash".into(),
                thinking_level: Some("high".into()),
            })
        );
        // 档位缺省（null / 没有这个字段）都当"不指定"。
        let no_level =
            json!({ "key": { "provider": "local", "modelId": "m" }, "thinkingLevel": null });
        assert_eq!(
            BtwAskModel::from_value(&no_level).map(|model| model.thinking_level),
            Ok(None)
        );
        let missing_level = json!({ "key": { "provider": "local", "modelId": "m" } });
        assert_eq!(
            BtwAskModel::from_value(&missing_level).map(|model| model.thinking_level),
            Ok(None)
        );
        // 不可信输入：缺 key、空键、控制字符、超长、未知档位都拒绝。
        assert!(BtwAskModel::from_value(&json!({})).is_err());
        assert!(
            BtwAskModel::from_value(&json!({ "key": { "provider": "", "modelId": "m" } })).is_err()
        );
        assert!(BtwAskModel::from_value(
            &json!({ "key": { "provider": "p\u{7}", "modelId": "m" } })
        )
        .is_err());
        assert!(BtwAskModel::from_value(
            &json!({ "key": { "provider": "p", "modelId": "x".repeat(201) } })
        )
        .is_err());
        assert!(BtwAskModel::from_value(
            &json!({ "key": { "provider": "p", "modelId": "m" }, "thinkingLevel": "ultra" })
        )
        .is_err());
    }

    #[test]
    fn btw_switch_needed_only_for_a_different_choice() {
        let choice = |provider: &str, id: &str, level: Option<&str>| BtwAskModel {
            provider: provider.into(),
            model_id: id.into(),
            thinking_level: level.map(str::to_string),
        };
        let current = ("local".to_string(), "deepseek-v4.1-flash".to_string());
        // 一样（模型相同，且没选档位或选的档位就是当前档位）不用换。
        assert!(!btw_switch_needed(
            &choice("local", "deepseek-v4.1-flash", None),
            Some(&current),
            Some("high")
        ));
        assert!(!btw_switch_needed(
            &choice("local", "deepseek-v4.1-flash", Some("high")),
            Some(&current),
            Some("high")
        ));
        // 模型不同、档位不同、会话模型未知都要换。
        assert!(btw_switch_needed(
            &choice("local", "deepseek-v4-pro", None),
            Some(&current),
            Some("high")
        ));
        assert!(btw_switch_needed(
            &choice("local", "deepseek-v4.1-flash", Some("low")),
            Some(&current),
            Some("high")
        ));
        assert!(btw_switch_needed(
            &choice("local", "deepseek-v4.1-flash", None),
            None,
            None
        ));
    }

    #[test]
    fn btw_running_covers_follow_ups() {
        assert!(btw_running(&[json!({ "status": "running" })]));
        assert!(!btw_running(&[json!({ "status": "complete" })]));
        // 追问在跑：记录自己的状态是第一问的（已经答完），看最后一条追问。
        assert!(btw_running(&[json!({
            "status": "complete",
            "followUps": [{ "status": "complete" }, { "status": "running" }],
        })]));
        assert!(!btw_running(&[json!({
            "status": "complete",
            "followUps": [{ "status": "complete" }],
        })]));
    }

    #[test]
    fn btw_note_id_binds_and_never_guesses_during_an_ask() {
        let record = |id: &str, question: &str| json!({ "id": id, "question": question });
        let records = vec![
            record("a", "Same question"),
            record("b", "Same question"),
            record("c", "Another question"),
        ];
        let same = normalize_question("Same question");
        let another = normalize_question("Another question");
        // 绑定过、第一问没变：用绑定（提问期间也一样）。
        let bound = ("live:1".to_string(), same.clone());
        assert_eq!(
            resolve_btw_note_id(Some(&bound), &same, true, &records),
            Some("live:1".to_string())
        );
        // 便签节点 id 被复用（第一问变了）：绑定作废，按"唯一一条"认。
        assert_eq!(
            resolve_btw_note_id(Some(&bound), &another, false, &records),
            Some("c".to_string())
        );
        // 没绑定、同问题两条：不猜（提问期间更不猜）。
        assert_eq!(resolve_btw_note_id(None, &same, false, &records), None);
        assert_eq!(resolve_btw_note_id(None, &another, true, &records), None);
        // 没绑定、唯一一条：认。
        assert_eq!(
            resolve_btw_note_id(None, &another, false, &records),
            Some("c".to_string())
        );
    }

    #[test]
    fn current_model_key_prefers_chosen_then_session_then_record() {
        let runner = make_runner(None);
        // 任务记录里创建时的模型是最后的兜底。
        assert_eq!(
            runner.current_model_key(),
            Some(("deepseek".into(), "deepseek-v4-flash".into()))
        );
        *runner.session_model.lock() = Some(("session".into(), "model".into()));
        assert_eq!(
            runner.current_model_key(),
            Some(("session".into(), "model".into()))
        );
        *runner.chosen_key.lock() = Some(("chosen".into(), "model".into()));
        assert_eq!(
            runner.current_model_key(),
            Some(("chosen".into(), "model".into()))
        );
    }

    #[test]
    fn model_switching_flag_is_exposed_in_task_state() {
        let runner = make_runner(None);
        let commands = RunnerCommands {
            runner: Arc::clone(&runner),
        };
        assert_eq!(runner.state_json()["modelSwitching"], json!(false));
        commands.set_model_switching(true);
        assert_eq!(runner.state_json()["modelSwitching"], json!(true));
        commands.set_model_switching(false);
        assert_eq!(runner.state_json()["modelSwitching"], json!(false));
    }

    #[test]
    fn applying_model_catalog_updates_running_task_window() {
        let runner = make_runner(None);
        let mut model = catalog_model("deepseek", "deepseek-v4-flash", "DeepSeek V4 Flash");
        model["contextWindow"] = json!(400_000);
        runner.apply_model_catalog(vec![model]);
        assert_eq!(runner.state_json()["model"]["contextWindow"], json!(400_000));
    }

    #[test]
    fn working_thinking_change_is_exposed_immediately_without_blocking_omp() {
        let runner = make_runner(None);
        runner.machine.lock().working = true;
        runner.running_work.store(false, Ordering::SeqCst);
        // 流式生成时 omp 不执行 thinking.cycle：命令立即成功，档位先通过 TaskState 显示并写进记录。
        runner.set_thinking_level("high").unwrap();
        assert_eq!(runner.pending_thinking_level.lock().as_deref(), Some("high"));
        assert_eq!(runner.state_json()["thinkingLevel"], json!("high"));
        // 指定思考档位的发送目标在运行中也走暂存，不会在 ui_lock 里卡着等 omp 超时。
        runner.machine.lock().working = true;
        runner.pending_thinking_level.lock().take();
        runner
            .apply_prompt_target_locked(None, Some("max"))
            .unwrap();
        assert_eq!(runner.pending_thinking_level.lock().as_deref(), Some("max"));
        assert_eq!(runner.state_json()["thinkingLevel"], json!("max"));
        assert!(runner.set_thinking_level("bogus").is_err());
    }

    #[test]
    fn task_picker_returns_cached_catalog_and_refreshes_in_background() {
        let model = |id: &str| json!({ "key": { "provider": "test", "modelId": id }, "name": id });
        let initial = vec![model("model-a")];
        let refreshed = vec![model("model-b")];
        let host = Arc::new(CatalogHost {
            initial: initial.clone(),
            refreshed: refreshed.clone(),
            refresh_calls: AtomicUsize::new(0),
        });
        let runner = TspRunner::new(task_record(None), project(), host.clone());
        // start_locked 的启动目录读取：这里直接写缓存，不起 omp 进程。
        *runner.catalog.lock() = runner.host.model_catalog(false);
        // 打开选择器立即拿到缓存；现读在后台完成，不挡界面。
        assert_eq!(runner.list_models(), initial);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && *runner.catalog.lock() != refreshed {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(runner.list_models(), refreshed);
        assert_eq!(runner.list_models(), refreshed);
        assert_eq!(host.refresh_calls.load(Ordering::SeqCst), 1);

        // 现读失败（空）时保留上次的目录，不清空选择器；30 秒内不重复现读。
        let stale_host = Arc::new(CatalogHost {
            initial: initial.clone(),
            refreshed: Vec::new(),
            refresh_calls: AtomicUsize::new(0),
        });
        let runner = TspRunner::new(task_record(None), project(), stale_host.clone());
        *runner.catalog.lock() = runner.host.model_catalog(false);
        assert_eq!(runner.list_models(), initial);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && stale_host.refresh_calls.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(runner.list_models(), initial);
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(stale_host.refresh_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn candidates_put_the_current_file_first_and_dedupe() {
        let mut record = task_record(Some("C:/sessions/current.jsonl".into()));
        record.left_session_files = Some(vec![
            "C:/sessions/current.jsonl".into(),
            "C:/sessions/left.jsonl".into(),
        ]);
        record.fork_from = Some("C:/sessions/left.jsonl".into());
        assert_eq!(
            candidate_session_files(&record, Some("C:/sessions/current.jsonl")),
            ["C:/sessions/current.jsonl", "C:/sessions/left.jsonl"]
        );
        // omp 刚报的会话文件还没写进记录：它排在最前；leftSessionFiles 原样跟在后面（上游语义）。
        assert_eq!(
            candidate_session_files(&record, Some("C:/sessions/pending.jsonl")),
            [
                "C:/sessions/pending.jsonl",
                "C:/sessions/current.jsonl",
                "C:/sessions/left.jsonl"
            ]
        );
        assert!(candidate_session_files(&task_record(None), None).is_empty());
    }

    #[test]
    fn rewind_at_rejects_user_include_and_assistant_before() {
        let dir = temp_dir("rewind");
        let file = dir.join("session.jsonl");
        let timestamp = "2026-12-11T00:00:00.000Z";
        let text = [
            json!({ "type": "session", "version": 3, "id": "s1", "timestamp": timestamp, "cwd": "C:/p" }),
            json!({
                "type": "message",
                "id": "u1",
                "parentId": null,
                "message": { "role": "user", "content": [{ "type": "text", "text": "hello" }] },
            }),
            json!({
                "type": "message",
                "id": "a1",
                "parentId": "u1",
                "message": { "role": "assistant", "content": [{ "type": "text", "text": "hi" }] },
            }),
        ]
        .iter()
        .map(|row| row.to_string())
        .collect::<Vec<_>>()
        .join("\n");
        std::fs::write(&file, format!("{text}\n")).unwrap();
        let runner = make_runner(Some(file.to_string_lossy().into_owned()));

        assert!(runner
            .rewind_at("u1", true, false)
            .unwrap_err()
            .contains("include=false"));
        assert!(runner
            .rewind_at("a1", false, false)
            .unwrap_err()
            .contains("include=true"));
        assert!(runner
            .rewind_at("nope", true, false)
            .unwrap_err()
            .contains("not in this session"));
        // 文件末尾的回答本来就是叶子：不用发 /tree，也不留叶子覆盖。
        let (text, summarized) = runner.rewind_at("a1", true, false).unwrap();
        assert_eq!(text, "");
        assert!(!summarized);
        assert!(runner.leaf_override_for_file().is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn workflow_watch_publishes_without_document_changes() {
        struct WatchHost {
            runs: Mutex<Vec<Value>>,
            states: Mutex<Vec<Value>>,
        }

        impl RunnerHost for WatchHost {
            fn persist(&self, _id: &str, _patch: Value) -> Result<TaskRecord, String> {
                Err("persist is not used in these tests".into())
            }
            fn is_foreground(&self, _id: &str) -> bool {
                false
            }
            fn on_state(&self, state: Value) {
                self.states.lock().push(state);
            }
            fn on_batch(&self, _batch: Value) {}
            fn on_btw(&self, _payload: Value) {}
            fn on_notice(&self, _notice: Value) {}
            fn on_composer_prefill(&self, _draft: Value) {}
            fn build_launch(
                &self,
                _record: &TaskRecord,
                _project: &Project,
            ) -> Result<LaunchSpec, String> {
                Err("launch is not used in these tests".into())
            }
            fn model_catalog(&self, _refresh: bool) -> Vec<Value> {
                Vec::new()
            }
            fn assert_can_start(&self) -> Result<(), String> {
                Ok(())
            }
            fn appearance(&self) -> (bool, bool) {
                (true, false)
            }
            fn workflow_runs(&self, _cwd: &str, _session_file: Option<&str>) -> Vec<Value> {
                self.runs.lock().clone()
            }
        }

        let host = Arc::new(WatchHost {
            runs: Mutex::new(Vec::new()),
            states: Mutex::new(Vec::new()),
        });
        let runner = TspRunner::new(
            task_record(Some("C:/sessions/current.jsonl".into())),
            project(),
            host.clone(),
        );
        *host.runs.lock() = vec![json!({ "runId": "r1", "status": "running" })];

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let published = host.states.lock().iter().rev().find_map(|state| {
                state
                    .get("workflows")
                    .and_then(Value::as_array)
                    .filter(|runs| !runs.is_empty())
                    .cloned()
            });
            if let Some(runs) = published {
                assert_eq!(runs[0]["runId"], "r1");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "workflow watcher did not publish"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        runner.dispose();
    }

    fn catalog_model(provider: &str, model_id: &str, name: &str) -> Value {
        json!({
            "key": { "provider": provider, "modelId": model_id },
            "name": name,
            "contextWindow": 200_000,
            "reasoning": true,
            "acceptsImages": false,
            "maxTokens": null,
            "thinkingEfforts": ["low", "high"],
            "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
            "intelligence": null,
            "catalogTps": null,
        })
    }

    fn composer_with_model(name: &str, cost: Option<f64>) -> ComposerInfo {
        ComposerInfo {
            model_name: Some(name.to_string()),
            effort: Some("high".into()),
            context: None,
            cost,
            subagent_cost: None,
            ai_credits: None,
            fast: false,
        }
    }

    #[test]
    fn resolve_model_prefers_matching_name_then_chosen_session_then_record() {
        let mut record = task_record(None);
        record.model = Some(ModelKey {
            provider: "a".into(),
            model_id: "opus-a".into(),
        });
        let catalog = vec![
            catalog_model("a", "opus-a", "Opus 5.5"),
            catalog_model("b", "opus-b", "Opus 5.5"),
            catalog_model("c", "sonnet", "Sonnet 5"),
        ];
        let composer = composer_with_model("Opus 5.5", None);
        let key = |provider: &str, model_id: &str| (provider.to_string(), model_id.to_string());

        // 刚选的模型只在同名的候选里生效：选的是另一个模型时不要它。
        assert_eq!(
            resolve_model(
                &record,
                Some(&composer),
                &catalog,
                Some(&key("c", "sonnet")),
                None,
            )
            .unwrap()["key"]["provider"],
            json!("a")
        );
        assert_eq!(
            resolve_model(
                &record,
                Some(&composer),
                &catalog,
                Some(&key("b", "opus-b")),
                None,
            )
            .unwrap()["key"]["provider"],
            json!("b")
        );
        // 没刚选的：会话文件里当前的优先，再是任务记录里的。
        assert_eq!(
            resolve_model(
                &record,
                Some(&composer),
                &catalog,
                None,
                Some(&key("b", "opus-b")),
            )
            .unwrap()["key"]["provider"],
            json!("b")
        );
        assert_eq!(
            resolve_model(&record, Some(&composer), &catalog, None, None).unwrap()["key"]
                ["provider"],
            json!("a")
        );
        // 目录里没有这个显示名：造一个 provider 为空的占位（参考版的行为），不回退到别的模型。
        let unknown = resolve_model(
            &record,
            Some(&composer_with_model("Unknown 9", None)),
            &catalog,
            Some(&key("c", "sonnet")),
            None,
        )
        .unwrap();
        assert_eq!(unknown["name"], json!("Unknown 9"));
        assert_eq!(unknown["key"]["provider"], json!(""));
        assert_eq!(unknown["key"]["modelId"], json!("Unknown 9"));
    }

    #[test]
    fn record_model_falls_back_to_a_placeholder_without_a_catalog() {
        let record = task_record(None);
        let model = resolve_model(&record, None, &[], None, None).unwrap();
        assert_eq!(model["key"]["provider"], json!("deepseek"));
        assert_eq!(model["key"]["modelId"], json!("deepseek-v4-flash"));
        assert_eq!(model["name"], json!("deepseek-v4-flash"));
    }

    #[test]
    fn session_usage_merges_composer_cost_with_file_totals() {
        let runner = make_runner(None);
        *runner.composer.lock() = Some(ComposerInfo {
            cost: Some(1.25),
            subagent_cost: Some(0.5),
            ai_credits: Some(crate::tsp::composer::AiCredits {
                credits: 2.0,
                partial: true,
            }),
            ..composer_with_model("m", Some(1.25))
        });
        *runner.session_totals.lock() = Some(SessionTotals {
            input: 10.0,
            output: 5.0,
            cache_read: 3.0,
            cache_write: 2.0,
            total: 20.0,
            requests: 4,
            whole_tokens: 60.0,
        });
        let usage = runner.state_json()["sessionUsage"].clone();
        assert_eq!(usage["tokens"]["input"], json!(10.0));
        assert_eq!(usage["tokens"]["output"], json!(5.0));
        assert_eq!(usage["tokens"]["cacheRead"], json!(3.0));
        assert_eq!(usage["tokens"]["cacheWrite"], json!(2.0));
        assert_eq!(usage["tokens"]["total"], json!(20.0));
        assert_eq!(usage["cost"], json!(1.25));
        assert_eq!(usage["subagentCost"], json!(0.5));
        assert_eq!(usage["premiumRequests"], json!(0));
        assert_eq!(usage["requests"], json!(4));
        assert_eq!(usage["wholeTokens"], json!(60.0));
        assert_eq!(usage["aiCredits"]["credits"], json!(2.0));
        assert_eq!(usage["aiCredits"]["partial"], json!(true));

        // 会话文件还没读到：token 是 0，请求数和整段合计不带（参考版只在 totals 有值时带）。
        let runner = make_runner(None);
        *runner.composer.lock() = Some(composer_with_model("m", Some(0.5)));
        let usage = runner.state_json()["sessionUsage"].clone();
        assert_eq!(usage["tokens"]["input"], json!(0.0));
        assert_eq!(usage["cost"], json!(0.5));
        assert!(usage.get("requests").is_none());
        assert!(usage.get("wholeTokens").is_none());
        assert!(usage.get("aiCredits").is_none());

        // 输入框卡片上没有费用：不发 sessionUsage（哪怕会话文件里有累计）。
        let runner = make_runner(None);
        *runner.composer.lock() = Some(composer_with_model("m", None));
        *runner.session_totals.lock() = Some(SessionTotals::default());
        assert_eq!(runner.state_json()["sessionUsage"], Value::Null);
    }

    #[test]
    fn session_file_totals_and_current_model_feed_the_state() {
        let dir = temp_dir("usage-state");
        let file = dir.join("session.jsonl");
        let lines = [
            json!({ "type": "session" }),
            json!({ "type": "model_change", "id": "m1", "model": "p/one" }),
            json!({
                "type": "message", "id": "a1", "parentId": "m1",
                "message": {
                    "role": "assistant", "provider": "p", "model": "one", "stopReason": "stop",
                    "usage": {
                        "input": 10, "output": 5, "cacheRead": 3, "cacheWrite": 2,
                        "totalTokens": 20, "cost": { "total": 0.5 }
                    }
                }
            }),
        ];
        let mut text = String::new();
        for entry in lines {
            text.push_str(&serde_json::to_string(&entry).unwrap());
            text.push('\n');
        }
        std::fs::write(&file, text).unwrap();
        let runner = make_runner(Some(file.to_string_lossy().into_owned()));
        *runner.composer.lock() = Some(composer_with_model("one", Some(0.5)));
        runner.refresh_session_meta_now();
        let usage = runner.state_json()["sessionUsage"].clone();
        assert_eq!(usage["tokens"]["total"], json!(20.0));
        assert_eq!(usage["requests"], json!(1));
        assert_eq!(usage["wholeTokens"], json!(20.0));
        assert_eq!(
            runner.session_model.lock().clone(),
            Some(("p".to_string(), "one".to_string()))
        );
        runner.dispose();
        std::fs::remove_dir_all(dir).ok();
    }
}
