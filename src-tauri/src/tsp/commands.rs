// 任务级 TSP 会话命令：切模型 / 思考强度 / 快慢模式、压缩、斜杠命令、/context 报告。
// 和 Electron 版 src/main/tasks/tsp-commands.ts 对齐：都往 omp 的输入框发命令（或点输入框卡片上的控件）再等 omp 的回应，
// 一律串在任务的界面操作队列里（TspRunner 的 ui_lock），由 TspRunner 调用。
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};

use super::command_reply::{fresh_replies, is_refusal, reply_mark, ReplyTone};
use super::composer::{
    compaction_in_progress, derive_composer_info, find_composer_editor, find_composer_editor_any,
    find_composer_targets, find_message_target, find_picker, has_blocking_panel,
    has_queued_messages, message_delivery_observed, pending_image_count, user_message_count,
    ComposerInfo, MessageTarget, Picker, ACTION_CYCLE_THINKING, ACTION_PICK_MODEL,
    TSP_COMPOSER_UNAVAILABLE,
};
use super::document::{
    find_node, live_surfaces, plain_text, tree_nodes, DocNode, DocSurface, TspDocument,
};
use super::session::TspSession;

/// 切模型、切思考强度时等 omp 响应的上限：选择器（要读模型目录）打开、确认提示出现。
pub const PICKER_TIMEOUT_MS: u64 = 8_000;
/// 模型目录刚更新时，运行中的 omp 进程还会用旧快照画选择器第一帧，目录刷新是打开后异步完成的；
/// 第一帧没有目标模型时再等刷新后的帧，避免第一次切换误报不可用。
const PICKER_CATALOG_WAIT_MS: u64 = 5_000;
pub const CONFIRM_TIMEOUT_MS: u64 = 5_000;
pub const ESC_KEY: &str = "\x1b";
/// `run_quiet_command` 观察 toast 的时长；到点没有 toast 就算成功。
const QUIET_SETTLE_MS: u64 = 1_500;
/// `/compact` 要调模型：等压缩结局的上限。
const COMPACT_TIMEOUT_MS: u64 = 5 * 60_000;
/// `/delete` 之后等会话文件消失的上限和轮询间隔（实测删除在 200ms 内完成）。
const DELETE_TIMEOUT_MS: u64 = 10_000;
const DELETE_POLL_MS: u64 = 100;
/// 思考强度循环的最多步数（omp 最多 8 个级别，转满一圈就不会再有新的）。
const MAX_THINKING_CYCLES: usize = 10;
/// 读 /context 分类详情的总预算：超时后不再打开新分类，已读到的照常返回。
const DETAIL_BUDGET_MS: u64 = 30_000;
/// 单个分类里逐条拉全文的预算；超时就把还没拉到的条目留成预览。
const DETAIL_ENTRY_BUDGET_MS: u64 = 8_000;
/// 分类 / 条目切换后的短暂停顿，等 omp 把下一帧画完再发下一个 activate。
const DETAIL_SETTLE_MS: u64 = 120;
/// 单条全文的上限（字符）：再长就截断并留提示，免得 IPC 和 DOM 被撑爆。
const DETAIL_TEXT_MAX_CHARS: usize = 200_000;

pub(crate) const THINKING_LEVELS: [&str; 8] = [
    "auto", "off", "minimal", "low", "medium", "high", "xhigh", "max",
];

const ACTION_CONTEXT_REPORT: &str = "status.context";
const REPORT_ROLE: &str = "omp.overlay.report";
const CONTEXT_ROLE: &str = "omp.context";
const CATS_ROLE: &str = "omp.context.cats";
const ROW_ROLE: &str = "omp.context.cat";
const USED_ROLE: &str = "omp.context.used";
const CATEGORIES_SUFFIX: &str = "/categories";
const BUTTON_ROLE: &str = "omp.btn";
const NOTICE_ERROR_ROLE: &str = "omp.notice.error";

/// 任务运行时给命令层的依赖（TspRunner 实现）。
pub trait TspCommandsHost: Send + Sync {
    fn start(&self) -> Result<(), String>;
    fn session(&self) -> Option<Arc<TspSession>>;
    /// 等输入框就绪（不往审批里发）。
    fn await_composer(&self) -> Result<(String, String), String>;
    fn working(&self) -> bool;
    fn composer_info(&self) -> Option<ComposerInfo>;
    /// 刚在选择器里选的模型（读 / 写）。
    fn chosen_key(&self) -> Option<(String, String)>;
    fn set_chosen_key(&self, key: Option<(String, String)>);
    /// 正在由 Studio 驱动 omp 的模型选择器（切模型）：期间界面隐藏这个内部浮层，不让用户看到它一闪而过。
    fn set_model_switching(&self, _switching: bool) {}
    /// 按当前文档重读输入框卡片。
    fn sync_composer(&self);
    /// `/slow` 确认之后：记下状态并发布。
    fn set_slow_enabled(&self, enabled: bool);
    /// 切思考强度时转满一圈看到的档位：记成当前模型的档位（界面的档位列表跟着改正）。
    fn set_observed_thinking_levels(&self, levels: Vec<String>);
    /// 当前目标状态（TaskState.goal）。
    fn goal(&self) -> Option<Value>;
    /// 创建目标时先记下文字，会话记录读到之前显示它。
    fn expect_goal_objective(&self, objective: &str);
}

pub struct TspCommands {
    host: Arc<dyn TspCommandsHost>,
}

/// omp 的状态 toast 文字命中成功判据；函数指针让闭包能跨线程保存。
pub type ToastTest = fn(&str) -> bool;

impl TspCommands {
    pub fn new(host: Arc<dyn TspCommandsHost>) -> Self {
        Self { host }
    }

    fn composer_targets(
        &self,
    ) -> Result<(super::composer::ComposerTargets, Arc<TspSession>), String> {
        self.host.start()?;
        self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let targets = session
            .probe(find_composer_targets)?
            .ok_or_else(|| TSP_COMPOSER_UNAVAILABLE.to_string())?;
        Ok((targets, session))
    }

    /// 切模型：点 omp 输入框上的模型胶囊（action `status.model` = Alt+P）打开选择器，在选择器里 `activate` 那一项
    /// （item id 就是 `provider/model`）。omp 在 `setModelTemporary` 完成后才关掉选择器；错误留在 `omp.notice.error` 行里，
    /// 所以"选择器关了且没有新错误行"即为成功。提示文字 / 输入框显示名变化只用来提前确认：当前 omp 的 `showStatus`
    /// 不一定产生 toast，同名模型（如 google/local 的 Gemini 4 系列）的显示名也不变，过去会空等 5 秒后误报失败。
    /// 会话上下文比目标模型的窗口大时，omp 先用当前模型压缩、压缩完才切：选择器当场关掉、dock 里出现压缩行，这时改按压缩的上限等。
    /// omp 写出的错误行原文抛出，模型没换。
    pub fn set_model(&self, provider: &str, model_id: &str) -> Result<(), String> {
        let id = format!("{provider}/{model_id}");
        let (targets, session) = self.composer_targets()?;
        let model = targets
            .model
            .ok_or_else(|| "omp's model switcher is not available".to_string())?;
        self.host.set_model_switching(true);
        let result =
            self.set_model_with_picker(provider, model_id, &id, &targets.sf, &session, &model);
        self.host.set_model_switching(false);
        result
    }

    fn set_model_with_picker(
        &self,
        provider: &str,
        model_id: &str,
        id: &str,
        sf: &str,
        session: &TspSession,
        model: &str,
    ) -> Result<(), String> {
        let name_before = self.host.composer_info().and_then(|info| info.model_name);
        session
            .send_event(json!({ "ev": "action", "sf": sf, "id": model, "act": ACTION_PICK_MODEL }));
        let opened = session.wait_for(
            find_picker,
            Duration::from_millis(PICKER_TIMEOUT_MS),
            "omp's model picker did not open in time",
        )?;
        let picker = match ensure_model_picker(id, opened, || {
            let wanted = id.to_string();
            session
                .wait_for(
                    move |document| {
                        find_picker(document)
                            .filter(|picker| picker.items.iter().any(|item| item == &wanted))
                    },
                    Duration::from_millis(PICKER_CATALOG_WAIT_MS),
                    "omp's model picker did not list the requested model in time",
                )
                .ok()
        }) {
            Ok(picker) => picker,
            Err(error) => {
                close_model_picker(session);
                return Err(error);
            }
        };
        let previous_choice = self.host.chosen_key();
        self.host
            .set_chosen_key(Some((provider.to_string(), model_id.to_string())));
        let errors_before: Vec<(String, String)> = session.probe(error_lines)?;
        let replies_before: std::collections::HashSet<String> = session.probe(reply_mark)?;
        let marker = format!("Session-only model: {id}");
        session
            .send_event(json!({ "ev": "activate", "sf": picker.sf, "id": picker.id, "item": id }));
        let outcome = {
            let marker = marker.clone();
            let name_before = name_before.clone();
            let errors_before = errors_before.clone();
            let replies_before = replies_before.clone();
            move |document: &TspDocument| -> Option<ModelOutcome> {
                model_switch_outcome(
                    document,
                    &marker,
                    name_before.as_deref(),
                    &errors_before,
                    &replies_before,
                )
            }
        };
        let settle = {
            let outcome = outcome.clone();
            move |document: &TspDocument| match outcome(document) {
                Some(ModelOutcome::Settled(result)) => Some(ModelOutcome::Settled(result)),
                _ => None,
            }
        };
        let first = session.wait_for(
            outcome,
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            &format!("omp did not confirm switching to {id}"),
        );
        let settled = match first {
            Ok(ModelOutcome::Settled(result)) => result,
            Ok(ModelOutcome::Compacting) => match session.wait_for(
                settle,
                Duration::from_millis(COMPACT_TIMEOUT_MS),
                &format!("omp did not finish compacting before switching to {id}"),
            ) {
                Ok(ModelOutcome::Settled(result)) => result,
                _ => Err(format!(
                    "omp did not finish compacting before switching to {id}"
                )),
            },
            Err(error) => Err(error),
        };
        match settled {
            Ok(()) => {
                self.host.sync_composer();
                Ok(())
            }
            Err(error) => {
                // 别的错误（没有 key 等）选择器可能还开着：关掉它，别挡着输入框。
                self.host.set_chosen_key(previous_choice);
                if session
                    .probe(|document| find_picker(document).is_some())
                    .unwrap_or(false)
                {
                    close_model_picker(session);
                }
                Err(error)
            }
        }
    }

    /// 切思考强度：反复点 omp 的思考强度节点（action `thinking.cycle` = ⇧⇥）直到显示目标级别。
    /// omp 按模型支持的级别循环，转满一圈还没有就是这个模型不支持：这一圈看到的档位交给宿主改正界面的档位列表。
    pub fn set_thinking_level(&self, level: &str) -> Result<(), String> {
        self.set_thinking_level_with_timeout(level, Duration::from_millis(CONFIRM_TIMEOUT_MS))
    }

    /// 同上，但每步等 omp 改档位的上限可调：运行中后台补切时用短超时，不占着 `ui_lock` 干等流式生成。
    pub fn set_thinking_level_with_timeout(
        &self,
        level: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        if !THINKING_LEVELS.contains(&level) {
            return Err(format!("unknown thinking level {level}"));
        }
        let (targets, session) = self.composer_targets()?;
        let effort = targets
            .effort
            .ok_or_else(|| "omp's thinking effort control is not available".to_string())?;
        let start = session
            .probe(|document| derive_composer_info(document).and_then(|info| info.effort))?;
        if start.as_deref() == Some(level) {
            return Ok(());
        }
        let mut seen: Vec<String> = start.iter().cloned().collect();
        let mut shown = start.clone();
        for _ in 0..MAX_THINKING_CYCLES {
            let before = shown.clone();
            session.send_event(
                json!({ "ev": "action", "sf": targets.sf, "id": effort, "act": ACTION_CYCLE_THINKING }),
            );
            let check = move |document: &TspDocument| {
                let current = derive_composer_info(document).and_then(|info| info.effort);
                match current {
                    Some(current) if Some(&current) != before.as_ref() => Some(current),
                    _ => None,
                }
            };
            shown = Some(session.wait_for(
                check,
                timeout,
                "omp did not change the thinking effort",
            )?);
            if shown.as_deref() == Some(level) {
                self.host.sync_composer();
                return Ok(());
            }
            if shown == start {
                break;
            }
            if let Some(current) = &shown {
                if !seen.contains(current) {
                    seen.push(current.clone());
                }
            }
        }
        // 转回了起点 = 看全了这一圈；起点读不到时转满步数也算。
        let levels: Vec<String> = seen
            .iter()
            .filter(|text| THINKING_LEVELS.contains(&text.as_str()))
            .cloned()
            .collect();
        log::warn!(
            "thinking level {level} is not in omp's cycle for this model: {}",
            seen.join(", ")
        );
        self.host.set_observed_thinking_levels(levels);
        Err(format!(
            "thinking level {level} is not available for this model (omp offers: {})",
            seen.join(", ")
        ))
    }

    /// `/fast on|off`。成功 = 确认回话，或输入框模型名后的闪电图标变成预期（19.x 可能不回话）；模型不支持时 omp 的原文作为错误抛出。
    pub fn set_fast_mode(&self, enabled: bool) -> Result<(), String> {
        if enabled && self.host.composer_info().is_some_and(|info| info.fast) {
            return Ok(());
        }
        let done: Arc<dyn Fn(&TspDocument) -> bool + Send + Sync> = if enabled {
            Arc::new(|document| {
                crate::tsp::composer::derive_composer_info(document).is_some_and(|info| info.fast)
            })
        } else {
            Arc::new(|document| {
                crate::tsp::composer::derive_composer_info(document).is_some_and(|info| !info.fast)
            })
        };
        self.run_slash(
            if enabled { "/fast on" } else { "/fast off" },
            Some(if enabled {
                fast_enabled_toast
            } else {
                fast_disabled_toast
            }),
            Some(done),
        )?;
        self.host.sync_composer();
        Ok(())
    }

    /// `/slow on|off`。omp 的界面上没有慢速模式的状态节点，状态按它的回话（"Slow mode on: …" / "Slow mode off: …"）记。
    pub fn set_slow_mode(&self, enabled: bool) -> Result<(), String> {
        let text = self.run_slash(
            if enabled { "/slow on" } else { "/slow off" },
            Some(slow_mode_toast),
            None,
        )?;
        self.host
            .set_slow_enabled(slow_mode_enabled(&text) == Some(true));
        Ok(())
    }

    /// 经 omp 的 `/delete` 删掉会话：发命令后轮询文件，文件真的不在了才算成功。
    /// omp 的删除是尽力而为，删不掉也会说 Session deleted，所以不能只看 toast。
    pub fn delete_session(&self, file: &str) -> Result<(), String> {
        if file_missing(file) {
            return Ok(());
        }
        self.host.start()?;
        let target = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let before = session.probe(reply_mark)?;
        session
            .send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": "/delete" }));
        let deadline = Instant::now() + Duration::from_millis(DELETE_TIMEOUT_MS);
        loop {
            if file_missing(file) {
                return Ok(());
            }
            if self.host.session().is_none() {
                return Err("the omp process exited".into());
            }
            let failure = session.probe({
                let before = before.clone();
                move |document: &TspDocument| {
                    fresh_replies(document, &before)
                        .into_iter()
                        .find(|reply| reply.tone != ReplyTone::Info)
                        .map(|reply| reply.text)
                }
            })?;
            if let Some(failure) = failure {
                return Err(failure);
            }
            if Instant::now() >= deadline {
                return Err("omp did not delete the session file".into());
            }
            std::thread::sleep(Duration::from_millis(DELETE_POLL_MS));
        }
    }

    /// `/compact`：成功 = main 里新增 `omp.compaction` 分隔，失败 = 新增 "Error: Compaction failed: …"（原文抛出）。
    pub fn compact(&self) -> Result<(), String> {
        self.run_compaction("/compact")
    }

    /// `/handoff`：总结会话成交接文档并就地压缩，结局的判定和 `/compact` 相同。
    pub fn handoff(&self) -> Result<(), String> {
        self.run_compaction("/handoff")
    }

    /// 任意 omp 压缩命令（`/compact`、`/compact soft|remote|snapcompact`、`/handoff`），结局判定同上。
    pub fn compact_command(&self, text: &str) -> Result<(), String> {
        self.run_compaction(text)
    }

    fn run_compaction(&self, text: &str) -> Result<(), String> {
        self.host.start()?;
        let target = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let before = session.probe(compaction_mark)?;
        let errors_before = session.probe(error_lines)?;
        let replies_before = session.probe(reply_mark)?;
        session.send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": text }));
        let check = move |document: &TspDocument| -> Option<CompactionOutcome> {
            if let Some(outcome) = compaction_outcome(document, &before) {
                return Some(outcome);
            }
            // 挂起不做的压缩（Already compacted / Nothing to compact 等）omp 只显示一条提示，
            // 不写会话文件；不能干等 5 分钟超时。
            if let Some(notice) = new_error_line(document, &errors_before)
                .filter(|notice| compaction_terminal_notice(notice))
            {
                return Some(CompactionOutcome::Failed(notice));
            }
            fresh_replies(document, &replies_before)
                .into_iter()
                .find(|reply| compaction_terminal_notice(&reply.text))
                .map(|reply| CompactionOutcome::Failed(reply.text))
        };
        let outcome = session.wait_for(
            check,
            Duration::from_millis(COMPACT_TIMEOUT_MS),
            &format!("omp did not finish {text}"),
        )?;
        match outcome {
            CompactionOutcome::Ok => Ok(()),
            CompactionOutcome::Failed(error) => Err(error),
        }
    }

    /// 运行中按空提交（CLI 再按一次 Enter）：omp 中断并消费排队消息。没有排队 / 不在跑时什么也不做；
    /// 有排队但输入框此刻不能提交（提问、审批、面板、聚焦子代理、草稿、排队图片）时按 composer_unavailable 报错，不静默成功。
    pub fn submit_queued_messages(&self) -> Result<(), String> {
        if !self.host.working() {
            return Ok(());
        }
        self.host.start()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        if !session.probe(has_queued_messages)? {
            return Ok(());
        }
        let Some((sf, id)) = session.probe(queued_submit_target)? else {
            return Err(TSP_COMPOSER_UNAVAILABLE.into());
        };
        session.send_event(json!({ "ev": "action", "sf": sf, "id": id, "act": "submit" }));
        session.wait_for(
            |document| (!has_queued_messages(document)).then_some(true),
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp has not confirmed delivery of the queued messages; check the task before sending again",
        )?;
        Ok(())
    }

    /// 会话级斜杠命令：发 `text`，等 omp 的回话（18.x 的 toast、19.x 的 notice 行），返回它的原文。
    /// `success` 判定哪句回话算成功；没给时第一句新回话就是结果，除非它是拒绝（warning / error 行），那就原文抛出。
    /// 给了 `success` 而出现新的、不满足它的回话就当失败，原文抛出。
    pub fn run_session_command(
        &self,
        text: &str,
        success: Option<ToastTest>,
    ) -> Result<String, String> {
        self.run_slash(text, success, None)
    }

    /// 扩展注册的斜杠命令（`/workflows …`）用 `ctx.ui.notify` 回应：成功是 `omp.notice.info`
    /// 行、失败是 warning / error 行，不是状态 toast。这里同时看 toast 和 notice 行。
    pub fn run_notice_command(&self, text: &str, success: ToastTest) -> Result<String, String> {
        self.run_slash(text, Some(success), None)
    }

    /// `done`：omp 成功时可能一句话都不说、只改状态节点的命令（19.x 的 `/goal pause`、`/fast on`）用它按文档判成功，返回 ""。
    fn run_slash(
        &self,
        text: &str,
        success: Option<ToastTest>,
        done: Option<Arc<dyn Fn(&TspDocument) -> bool + Send + Sync>>,
    ) -> Result<String, String> {
        self.host.start()?;
        let target = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let before = session.probe(reply_mark)?;
        session.send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": text }));
        let check = {
            let before = before.clone();
            let done = done.clone();
            move |document: &TspDocument| -> Option<Result<String, String>> {
                let fresh = fresh_replies(document, &before);
                if let Some(success) = success {
                    if let Some(hit) = fresh.iter().find(|reply| success(&reply.text)) {
                        return Some(Ok(hit.text.clone()));
                    }
                }
                if let Some(first) = fresh.first() {
                    if success.is_some() || is_refusal(first) {
                        return Some(Err(first.text.clone()));
                    }
                    return Some(Ok(first.text.clone()));
                }
                if done.as_ref().is_some_and(|done| done(document)) {
                    return Some(Ok(String::new()));
                }
                None
            }
        };
        session.wait_for(
            check,
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            &format!("omp did not confirm {text}"),
        )?
    }

    /// 成功时 omp 可能什么都不说的会话命令（`/jobs kill <id>|all`、`/retry`、`/modelpreset` 改配置）。
    /// 发出后观察 `QUIET_SETTLE_MS`：满足 `success` 的回话原文返回；其余新的 toast 或 warning / error 行以原文 reject；
    /// info 行是 omp 的普通回话，原文返回（界面弹出来）；什么都没有算成功，返回 ""。
    pub fn run_quiet_command(
        &self,
        text: &str,
        success: Option<ToastTest>,
    ) -> Result<String, String> {
        self.host.start()?;
        let target = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let before = session.probe(reply_mark)?;
        session.send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": text }));
        let deadline = Instant::now() + Duration::from_millis(QUIET_SETTLE_MS);
        loop {
            let fresh = session.probe({
                let before = before.clone();
                move |document| fresh_replies(document, &before).into_iter().next()
            })?;
            if let Some(reply) = fresh {
                if reply.tone == ReplyTone::Info || success.is_some_and(|test| test(&reply.text)) {
                    return Ok(reply.text);
                }
                return Err(reply.text);
            }
            if Instant::now() >= deadline {
                return Ok(String::new());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// `/goal get|create|pause|resume|drop`；返回操作后的 TaskState.goal。
    pub fn goal(&self, op: &str, objective: Option<&str>) -> Result<Value, String> {
        match op {
            "get" => Ok(self.host.goal().unwrap_or(Value::Null)),
            "create" => {
                let text = normalize_goal_objective(objective.unwrap_or_default());
                if text.is_empty() {
                    return Err("goal objective is empty".into());
                }
                self.create_goal(&text)?;
                Ok(self.host.goal().unwrap_or(Value::Null))
            }
            "pause" | "resume" => {
                let test = if op == "pause" {
                    goal_paused
                } else {
                    goal_resumed
                };
                let paused = op == "pause";
                let done: Arc<dyn Fn(&TspDocument) -> bool + Send + Sync> =
                    Arc::new(move |doc| goal_settled(doc, paused));
                self.run_slash(&format!("/goal {op}"), Some(test), Some(done))?;
                Ok(self.host.goal().unwrap_or(Value::Null))
            }
            "drop" => {
                self.drop_goal()?;
                Ok(self.host.goal().unwrap_or(Value::Null))
            }
            other => Err(format!("unknown goal op {other}")),
        }
    }

    fn create_goal(&self, text: &str) -> Result<(), String> {
        self.host.start()?;
        let target = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let before = session.probe(reply_mark)?;
        let had_goal = self.host.goal().is_some();
        self.host.expect_goal_objective(text);
        session.send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": format!("/goal {text}") }));
        let check = move |document: &TspDocument| -> Option<Result<(), String>> {
            if !had_goal
                && crate::tsp::goal::derive_goal_fact(document)
                    .flatten()
                    .is_some()
            {
                return Some(Ok(()));
            }
            if let Some(fresh) = fresh_replies(document, &before).into_iter().next() {
                return Some(Err(fresh.text));
            }
            None
        };
        let outcome = session.wait_for(
            check,
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not confirm creating the goal",
        );
        // wait_for 是双层 Result：内层是 omp 的拒绝原话，外层是超时 / 进程退出。
        // 两层都要走同一失败清理，不能把内层 Err 当成创建成功。
        match outcome {
            Ok(inner) => inner.map_err(|error| {
                if !had_goal {
                    self.host.expect_goal_objective("");
                }
                error
            }),
            Err(error) => {
                if !had_goal {
                    self.host.expect_goal_objective("");
                }
                Err(error)
            }
        }
    }

    fn drop_goal(&self) -> Result<(), String> {
        self.host.start()?;
        let target = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let before = session.probe(reply_mark)?;
        session.send_event(
            json!({ "ev": "send", "sf": target.0, "id": target.1, "text": "/goal drop" }),
        );
        let prompt = match session.wait_for(
            move |document: &TspDocument| -> Option<Result<crate::tsp::goal::GoalDropPrompt, String>> {
                if let Some(prompt) = crate::tsp::goal::find_goal_drop_prompt(document) {
                    return Some(Ok(prompt));
                }
                fresh_replies(document, &before)
                    .into_iter()
                    .next()
                    .map(|reply| Err(reply.text))
            },
            Duration::from_millis(PICKER_TIMEOUT_MS),
            "omp did not ask to confirm dropping the goal",
        )? {
            Ok(prompt) => prompt,
            Err(error) => return Err(error),
        };
        session.send_event(
            json!({ "ev": "activate", "sf": prompt.sf, "id": prompt.id, "item": prompt.yes }),
        );
        let host = Arc::clone(&self.host);
        session.wait_for(
            move |document: &TspDocument| -> Option<()> {
                (crate::tsp::goal::find_goal_drop_prompt(document).is_none()
                    && host.goal().is_none())
                .then_some(())
            },
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not confirm dropping the goal",
        )?;
        Ok(())
    }

    /// `TaskCommand` → omp 的 `/命令` 文本，按命令的结局等不同的信号；返回 omp 的 toast 原文（没有时为空串）。
    pub fn run_task_command(&self, cmd: &Value) -> Result<String, String> {
        let text = task_command_text(cmd)?;
        match cmd.get("kind").and_then(Value::as_str).unwrap_or_default() {
            "compact" => {
                self.compact()?;
                Ok(String::new())
            }
            "handoff" => {
                self.handoff()?;
                Ok(String::new())
            }
            "todo" => self.run_todo_command(&text),
            // 成功时 omp 可能什么都不说；/jobs kill 的 info 回话是 omp 的普通回话，原文返回。
            "jobsKill" | "retry" => self.run_quiet_command(&text, None),
            // 预设命令里改配置的几种（switch / clear / save / delete），19.6.1 成功时什么都不发；失败是 warning 行。
            "modelPreset" if !matches!(cmd.get("op").and_then(Value::as_str), Some("list")) => {
                self.run_quiet_command(&text, Some(model_preset_done))
            }
            // 模式命令是切换：发之前看当前模式，发出后等模式变成预期的样子或 omp 弹确认。
            "plan" => self.run_mode_command(crate::tsp::facts::ModeOp::Plan, &text),
            "planReview" => self.run_mode_command(crate::tsp::facts::ModeOp::PlanReview, &text),
            "vibe" => self.run_mode_command(crate::tsp::facts::ModeOp::Vibe, &text),
            "loopStart" => self.run_mode_command(crate::tsp::facts::ModeOp::LoopStart, &text),
            "loopStop" => self.run_mode_command(crate::tsp::facts::ModeOp::LoopStop, &text),
            _ => {
                let reply = self.run_session_command(&text, None)?;
                // 用户在斜杠菜单里跑 `/slow on|off` 时状态也跟上（omp 没有慢速模式的状态节点）。
                if let Some(on) = slow_mode_enabled(&reply) {
                    self.host.set_slow_enabled(on);
                }
                Ok(reply)
            }
        }
    }

    /// `/todo <动词>`：18.x 成功 = 一条新回话（`Appended to Alpha: …` / `Started: …` …），返回它的原文；
    /// 19.6.1 成功时不说话，只改 HUD 待办（`omp.hud.todo`），返回 ""。失败是新增 error 行，原文抛出。
    fn run_todo_command(&self, text: &str) -> Result<String, String> {
        self.host.start()?;
        let target = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let before = session.probe(reply_mark)?;
        let errors_before = session.probe(error_lines)?;
        let phases_before = session.probe(crate::tsp::facts::todo_phases)?;
        session.send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": text }));
        let check = move |document: &TspDocument| -> Option<Result<String, String>> {
            todo_outcome(document, &before, &errors_before, &phases_before)
        };
        session.wait_for(
            check,
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            &format!("omp did not confirm {text}"),
        )?
    }

    /// omp 现算的上下文构成：点输入框上的上下文 meter（action `status.context`），读完点报告的 Close。
    /// 没有进程、输入框被提问 / 审批占着时为 None。
    pub fn read_context(&self) -> Result<Option<ContextReport>, String> {
        let Some(opened) = self.open_context_report()? else {
            return Ok(None);
        };
        self.close_context_report(&opened)?;
        Ok(Some(opened.shown.report))
    }

    /// /context 的分类详情：每个分类重新打开一次报告、activate 后读条目预览，读完关掉。
    /// 分类之间不复用报告状态：omp 19.x 的分类视图在连续 Back / activate 太快时会残留上一类的条目或让下一次 activate 丢失，
    /// 旧实现遇到一次失败就 break，后面的分类全空。逐类开合慢一点，但每个分类独立成败，某一类失败不影响其它类。
    pub fn read_context_detail(&self) -> Result<Option<ContextDetail>, String> {
        let Some(first) = self.open_context_report()? else {
            return Ok(None);
        };
        let report = first.shown.report.clone();
        self.close_context_report(&first)?;
        let mut categories = Vec::new();
        let deadline = Instant::now() + Duration::from_millis(DETAIL_BUDGET_MS);
        for row in &report.rows {
            if row.key == "free"
                || row.key == "buffer"
                || row.tokens == 0
                || is_context_breakdown(&row.key)
            {
                continue;
            }
            if Instant::now() >= deadline {
                log::warn!("context detail: budget exhausted before {}", row.key);
                break;
            }
            let entries = match self.read_context_category(&row.key) {
                Ok(entries) => entries,
                Err(error) => {
                    log::warn!("context detail: {} failed: {error}", row.key);
                    Vec::new()
                }
            };
            log::info!("context detail: {} -> {} entries", row.key, entries.len());
            categories.push(ContextDetailCategory {
                key: row.key.clone(),
                label: row.label.clone(),
                tokens: row.tokens,
                entries,
            });
        }
        Ok(Some(ContextDetail { report, categories }))
    }

    /// 重新打开报告，activate 一个分类，读条目，再关掉报告；不复用上一次的分类视图。
    fn read_context_category(&self, key: &str) -> Result<Vec<ContextDetailEntry>, String> {
        let Some(opened) = self.open_context_report()? else {
            return Ok(Vec::new());
        };
        let result = (|| {
            let Some(overview) = &opened.shown.overview else {
                return Ok(Vec::new());
            };
            let Some(index) = opened
                .shown
                .report
                .rows
                .iter()
                .position(|row| row.key == key)
            else {
                return Ok(Vec::new());
            };
            let Some(item) = overview.items.get(index) else {
                return Ok(Vec::new());
            };
            // 报告画完不等于 omp 已经能收 activate；给它一帧的余量。
            std::thread::sleep(Duration::from_millis(DETAIL_SETTLE_MS));
            opened.session.send_event(json!({
                "ev": "activate",
                "sf": opened.shown.sf,
                "id": overview.id,
                "item": item,
            }));
            let view = opened.session.wait_for(
                find_context_category,
                Duration::from_millis(CONFIRM_TIMEOUT_MS),
                "omp did not open the context category",
            )?;
            let deadline = Instant::now() + Duration::from_millis(DETAIL_ENTRY_BUDGET_MS);
            Ok(expand_context_entries(&opened.session, &view, deadline))
        })();
        let _ = self.close_context_report(&opened);
        result
    }

    fn open_context_report(&self) -> Result<Option<OpenedContext>, String> {
        self.host.start()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let Some(targets) = session.probe(|document| {
            // 全屏面板、扩展自绘界面、Agent Hub、提问 / 审批盖着时报告会盖住它们：读不到。
            if has_blocking_panel(document) {
                return None;
            }
            let info = crate::tsp::task_status::derive_task_status(document);
            if info.ask.is_some() {
                return None;
            }
            find_composer_targets(document)
        })?
        else {
            return Ok(None);
        };
        let Some(context) = targets.context else {
            return Ok(None);
        };
        session.send_event(
            json!({ "ev": "action", "sf": targets.sf, "id": context, "act": ACTION_CONTEXT_REPORT }),
        );
        let shown = session.wait_for(
            find_context_report,
            Duration::from_millis(PICKER_TIMEOUT_MS),
            "omp did not show its context report",
        )?;
        Ok(Some(OpenedContext { session, shown }))
    }

    fn close_context_report(&self, opened: &OpenedContext) -> Result<(), String> {
        let close = opened
            .shown
            .close
            .as_ref()
            .ok_or_else(|| "omp's context report has no Close button".to_string())?;
        opened.session.send_event(
            json!({ "ev": "action", "sf": opened.shown.sf, "id": close.id, "act": close.act }),
        );
        opened.session.wait_for(
            |document| (!has_context_viewer(document)).then_some(true),
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not close its context report",
        )?;
        Ok(())
    }
}

enum ModelOutcome {
    Settled(Result<(), String>),
    Compacting,
}

/// 模型选择器选完之后的判定：
/// - 新出现错误行 → 失败（选择器会停在原地等用户处理，所以先于"还开着"检查）；
/// - 选择器还开着 → 还在切，继续等；
/// - 提示文字或输入框模型名变了 → 成功；
/// - 选择器关了但正在压缩 → 等压缩完再判定；
/// - 选择器关了、没有错误、也没在压缩 → 成功。当前 omp 的 `showStatus` 走行内状态行而不是
///   `omp.toast.status`，同名模型（如 google/local 的 Gemini 4 系列）显示名又不会变，
///   不能再靠提示文字或显示名判断，否则会空等 5 秒然后误报切换失败。
fn model_switch_outcome(
    document: &TspDocument,
    marker: &str,
    name_before: Option<&str>,
    errors_before: &[(String, String)],
    replies_before: &HashSet<String>,
) -> Option<ModelOutcome> {
    if let Some(error) = new_error_line(document, errors_before) {
        return Some(ModelOutcome::Settled(Err(error)));
    }
    if find_picker(document).is_some() {
        return None;
    }
    let confirmed = fresh_replies(document, replies_before)
        .iter()
        .any(|reply| reply.text.contains(marker));
    let renamed = derive_composer_info(document).and_then(|info| info.model_name);
    let changed = renamed.as_deref().is_some() && renamed.as_deref() != name_before;
    if confirmed || changed {
        return Some(ModelOutcome::Settled(Ok(())));
    }
    if compaction_in_progress(document) {
        return Some(ModelOutcome::Compacting);
    }
    Some(ModelOutcome::Settled(Ok(())))
}

/// `/modelpreset` 成功时的回话（omp 19.6.1 源码 `doe` / `iMn`；save 被项目配置盖住时句子更长，不算成功）。
fn model_preset_done(text: &str) -> bool {
    if text.starts_with("Switched to preset ")
        || text.starts_with("Left model preset")
        || text.starts_with("Deleted model preset ")
    {
        return true;
    }
    text.strip_prefix("Saved model preset \"")
        .and_then(|rest| rest.strip_suffix('"'))
        .is_some_and(|name| !name.contains('"'))
}

struct OpenedContext {
    session: Arc<TspSession>,
    shown: OmpContextReport,
}

fn fast_enabled_toast(text: &str) -> bool {
    text.starts_with("Fast mode enabled")
}

fn fast_disabled_toast(text: &str) -> bool {
    text.starts_with("Fast mode disabled")
}

fn slow_mode_toast(text: &str) -> bool {
    text.starts_with("Slow mode on") || text.starts_with("Slow mode off")
}

/// "Slow mode on: …" → Some(true)，"Slow mode off: …" → Some(false)。
fn slow_mode_enabled(text: &str) -> Option<bool> {
    if text.starts_with("Slow mode on") {
        Some(true)
    } else if text.starts_with("Slow mode off") {
        Some(false)
    } else {
        None
    }
}

/// 和 shared/tsp/queue-submit.ts 的 queuedSubmitTarget 一致：主会话输入框空着、没有排队图片、
/// 没有聚焦子代理，消息目标是没有审批的输入框（提问 / 面板 / 审批都不提交）。
pub(crate) fn queued_submit_target(doc: &TspDocument) -> Option<(String, String)> {
    if !has_queued_messages(doc)
        || crate::tsp::agent_hub::find_focus(doc).is_some()
        || pending_image_count(doc) > 0
    {
        return None;
    }
    let MessageTarget::Ready { sf, id, approval } = find_message_target(doc) else {
        return None;
    };
    if approval || find_composer_editor(doc)?.text != "" {
        return None;
    }
    Some((sf, id))
}

// ───── 错误行、压缩结局 ─────

fn notice_text(surface: &DocSurface, node: &DocNode) -> String {
    node.c
        .iter()
        .filter_map(|id| surface.nodes.get(id))
        .filter(|child| child.k == "text")
        .map(plain_text)
        .collect()
}

/// 文档里所有 omp 错误行（文档顺序）：`<surface>/<节点 id>` → 文字。
fn error_lines(document: &TspDocument) -> Vec<(String, String)> {
    let mut lines = Vec::new();
    for surface in live_surfaces(document) {
        for node in tree_nodes(surface, &surface.id) {
            if node.k == "row" && node.role() == Some(NOTICE_ERROR_ROLE) {
                let text = notice_text(surface, node);
                if !text.is_empty() {
                    lines.push((format!("{}/{}", surface.id, node.id), text));
                }
                continue;
            }
            if node.k != "text" {
                continue;
            }
            let Some(spans) = node.p.get("spans").and_then(Value::as_array) else {
                continue;
            };
            let text: String = spans
                .iter()
                .filter_map(|span| span.get("t").and_then(Value::as_str))
                .collect();
            let is_error = spans.iter().any(|span| {
                span.get("s")
                    .and_then(Value::as_str)
                    .is_some_and(|style| style.split_whitespace().any(|word| word == "error"))
            });
            if is_error && text.starts_with("Error: ") {
                lines.push((format!("{}/{}", surface.id, node.id), text));
            }
        }
    }
    lines
}

/// `before` 里没有的第一条错误文字。
fn new_error_line(document: &TspDocument, before: &[(String, String)]) -> Option<String> {
    error_lines(document)
        .into_iter()
        .find(|(key, _)| !before.iter().any(|(known, _)| known == key))
        .map(|(_, text)| text)
}

/// 发 `/compact` 之前文档里已经有的压缩分隔和错误（按节点 id），之后只看新增的。
#[derive(Clone)]
struct CompactionMark {
    sections: Vec<String>,
    errors: Vec<String>,
}

enum CompactionOutcome {
    Ok,
    Failed(String),
}

fn compaction_mark(document: &TspDocument) -> CompactionMark {
    let mut sections = Vec::new();
    for surface in live_surfaces(document) {
        for node in tree_nodes(surface, &surface.id) {
            if node.k == "section"
                && node.p.get("role").and_then(Value::as_str) == Some("omp.compaction")
            {
                sections.push(format!("{}/{}", surface.id, node.id));
            }
        }
    }
    let errors = error_lines(document)
        .into_iter()
        .filter(|(_, text)| compaction_failure(text))
        .map(|(key, _)| key)
        .collect();
    CompactionMark { sections, errors }
}

fn compaction_failure(text: &str) -> bool {
    let text = text.strip_prefix("Error: ").unwrap_or(text);
    text.starts_with("Compaction failed") || text.starts_with("Handoff failed")
}

/// 压缩命令提前结束的提示（跳过 / 失败 / 取消）：不会写会话文件，只显示一条通知。
/// 回退到下一个压缩方法的过程性提醒（“…; trying the next preferred …”）不算终局。
fn compaction_terminal_notice(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.contains("trying the next preferred") || lower.contains("trying next") {
        return false;
    }
    [
        "nothing to compact",
        "already compacted",
        "nothing to shake",
        "compaction already in progress",
        "cannot compact",
        "does not take focus instructions",
        "compaction failed",
        "handoff failed",
        "compaction cancelled",
        "handoff cancelled",
        "compaction skipped",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
        || (lower.contains("compaction")
            && (lower.contains(" failed:") || lower.contains(" unavailable")))
        || (lower.contains("snapcompact")
            && (lower.contains("cannot run") || lower.contains("needs a vision")))
}

fn compaction_outcome(
    document: &TspDocument,
    before: &CompactionMark,
) -> Option<CompactionOutcome> {
    for (key, text) in error_lines(document) {
        if compaction_failure(&text) && !before.errors.contains(&key) {
            return Some(CompactionOutcome::Failed(text));
        }
    }
    for surface in live_surfaces(document) {
        for node in tree_nodes(surface, &surface.id) {
            if node.k == "section"
                && node.p.get("role").and_then(Value::as_str) == Some("omp.compaction")
            {
                let key = format!("{}/{}", surface.id, node.id);
                if !before.sections.contains(&key) {
                    return Some(CompactionOutcome::Ok);
                }
            }
        }
    }
    None
}

// ───── /context 报告 ─────

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContextReportRow {
    pub key: String,
    pub label: String,
    pub tokens: u64,
}

/// omp 现算的上下文构成（点输入框上的上下文 meter 弹出的报告），行序照 omp。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContextReport {
    pub rows: Vec<ContextReportRow>,
    pub used: u64,
    pub window: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContextDetailEntry {
    pub label: String,
    pub text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContextDetailCategory {
    pub key: String,
    pub label: String,
    pub tokens: u64,
    pub entries: Vec<ContextDetailEntry>,
}

/// providers 设置里改了模型的上下文窗口后，运行中的 omp 进程还在用启动时读到的旧窗口：
/// 报告的总窗口 / 剩余空间按最新模型目录的窗口重算（已用和自动压缩预留保持不变）。
pub(crate) fn adjust_context_report_window(report: &mut ContextReport, model_window: Option<u64>) {
    let Some(window) = model_window.filter(|window| *window > 0) else {
        return;
    };
    if report.window == Some(window) {
        return;
    }
    let buffer: u64 = report
        .rows
        .iter()
        .filter(|row| row.key == "buffer")
        .map(|row| row.tokens)
        .sum();
    let free = window.saturating_sub(report.used.saturating_add(buffer));
    if let Some(row) = report.rows.iter_mut().find(|row| row.key == "free") {
        row.tokens = free;
    }
    report.window = Some(window);
}

/// /context 的展开详情。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContextDetail {
    pub report: ContextReport,
    pub categories: Vec<ContextDetailCategory>,
}

#[derive(Clone, Debug)]
struct Action {
    id: String,
    act: String,
}

#[derive(Clone, Debug)]
struct ContextOverview {
    id: String,
    items: Vec<String>,
}

#[derive(Clone, Debug)]
struct OmpContextReport {
    sf: String,
    close: Option<Action>,
    report: ContextReport,
    overview: Option<ContextOverview>,
}

#[derive(Clone, Debug)]
struct ContextCategoryView {
    sf: String,
    entries: Vec<ContextEntry>,
    back: Option<Action>,
    close: Option<Action>,
}

#[derive(Clone, Debug)]
struct ContextEntry {
    label: String,
    text: String,
    truncated: bool,
    open: Option<Action>,
}

#[derive(Clone, Debug)]
struct ContextEntryView {
    id: String,
    sf: String,
    label: String,
    text: String,
    back: Option<Action>,
    close: Option<Action>,
}

struct ParsedRows {
    rows: Vec<ContextReportRow>,
    used: Option<u64>,
    overview: Option<ContextOverview>,
}

fn last_segment(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).to_string()
}

/// omp 18.13 的连字符 id 换成 18.12 的写法（`built-in-tools` -> `builtInTools`）。
fn camel_case(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    let mut upper = false;
    for ch in id.chars() {
        if ch == '-' {
            upper = true;
            continue;
        }
        if upper {
            if ch.is_ascii_lowercase() {
                out.push(ch.to_ascii_uppercase());
            } else {
                out.push('-');
                out.push(ch);
            }
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// spans（或直接是字符串）连成纯文字；`skip_first` 用来去掉 `■ ` 色块。
fn spans_slice_text(value: Option<&Value>, skip_first: bool) -> String {
    let Some(value) = value else {
        return String::new();
    };
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    let Some(list) = value.as_array() else {
        return String::new();
    };
    let list = if skip_first && list.len() > 1 {
        &list[1..]
    } else {
        &list[..]
    };
    list.iter()
        .filter_map(|span| span.get("t").and_then(Value::as_str))
        .collect()
}

fn node_text(node: &DocNode) -> String {
    match node.p.get("spans") {
        Some(spans) if spans.is_array() => spans_slice_text(Some(spans), false),
        _ => node
            .p
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    }
}

fn action_of(node: &DocNode, key: &str) -> Option<Action> {
    let act = node
        .p
        .get("actions")
        .and_then(Value::as_object)
        .and_then(|actions| actions.get(key))
        .and_then(Value::as_str)?;
    Some(Action {
        id: node.id.clone(),
        act: act.to_string(),
    })
}

fn button_action(surface: &DocSurface, root: &DocNode, label: &str) -> Option<Action> {
    let node = find_node(surface, &root.id, |candidate| {
        candidate.role() == Some(BUTTON_ROLE)
            && (node_text(candidate).trim().to_lowercase() == label
                || candidate
                    .p
                    .get("actions")
                    .and_then(Value::as_object)
                    .and_then(|actions| actions.get("click"))
                    .and_then(Value::as_str)
                    == Some(label))
    })?;
    action_of(node, "click")
}

fn descendants<'a>(surface: &'a DocSurface, root: &DocNode) -> Vec<&'a DocNode> {
    let mut out = Vec::new();
    let mut stack: Vec<&str> = root.c.iter().rev().map(String::as_str).collect();
    while let Some(id) = stack.pop() {
        let Some(node) = surface.nodes.get(id) else {
            continue;
        };
        out.push(node);
        for child in node.c.iter().rev() {
            stack.push(child);
        }
    }
    out
}

/// 文档里 omp 的 /context 报告；没打开、行还没画全（没有剩余空间那一行）时为 None。
fn find_context_report(document: &TspDocument) -> Option<OmpContextReport> {
    for surface in live_surfaces(document) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        let Some(overlay) = find_node(surface, "layer", |node| {
            node.k == "overlay" && node.role() == Some(REPORT_ROLE)
        }) else {
            continue;
        };
        let Some(body) = find_node(surface, &overlay.id, |node| {
            node.role() == Some(CONTEXT_ROLE)
        }) else {
            continue;
        };
        let parsed = cat_rows(surface, body).or_else(|| list_rows(surface, body))?;
        if !parsed.rows.iter().any(|row| row.key == "free") {
            continue;
        }
        let used = parsed.used.unwrap_or_else(|| {
            parsed
                .rows
                .iter()
                .filter(|row| !is_non_category(&row.key))
                .map(|row| row.tokens)
                .sum()
        });
        let reserved: u64 = parsed
            .rows
            .iter()
            .filter(|row| is_non_category(&row.key))
            .map(|row| row.tokens)
            .sum();
        let total = used + reserved;
        let close = find_node(surface, &overlay.id, |node| {
            node.role() == Some(BUTTON_ROLE)
        })
        .and_then(|button| action_of(button, "click"));
        return Some(OmpContextReport {
            sf: surface.id.clone(),
            close,
            report: ContextReport {
                rows: parsed.rows,
                used,
                window: (total > used).then_some(total),
            },
            overview: parsed.overview,
        });
    }
    None
}

fn is_non_category(key: &str) -> bool {
    key == "free" || key == "buffer"
}

/// omp 19.x 在 toolOutput / toolCalls 的聚合行后面又列了每个工具的分项（tool-output/tool-0 等）。
/// 这些分项只是聚合值的拆解、不能 activate；列出来只会得到空详情，还会和聚合行重复计 token。
fn is_context_breakdown(key: &str) -> bool {
    let key = key.replace("%2F", "/").replace("%2f", "/");
    key.starts_with("toolOutput/") || key.starts_with("toolCalls/")
}

/// omp 18.12：`omp.context.cats` 下的行，title 里是精确的 token 数。
fn cat_rows(surface: &DocSurface, body: &DocNode) -> Option<ParsedRows> {
    let cats = find_node(surface, &body.id, |node| node.role() == Some(CATS_ROLE))?;
    let re = Regex::new(r"^(.+) · ([\d,]+) tokens$").ok()?;
    let mut rows = Vec::new();
    let mut items = Vec::new();
    for id in &cats.c {
        let Some(node) = surface.nodes.get(id) else {
            continue;
        };
        let Some(role) = node.role() else {
            continue;
        };
        if role != ROW_ROLE && !role.starts_with("omp.context.cat.") {
            continue;
        }
        let Some(title) = node.p.get("title").and_then(Value::as_str) else {
            continue;
        };
        let Some(caps) = re.captures(title) else {
            continue;
        };
        let Ok(tokens) = caps[2].replace(',', "").parse::<u64>() else {
            continue;
        };
        let key = last_segment(&node.id);
        rows.push(ContextReportRow {
            key: key.clone(),
            label: caps[1].to_string(),
            tokens,
        });
        items.push(key);
    }
    Some(ParsedRows {
        rows,
        used: None,
        overview: Some(ContextOverview {
            id: cats.id.clone(),
            items,
        }),
    })
}

/// omp 18.13：`…/categories` 列表的 item，value 是 `3.1K · 0.3%` 这样的缩写。
fn list_rows(surface: &DocSurface, body: &DocNode) -> Option<ParsedRows> {
    let list = find_node(surface, &body.id, |node| {
        node.k == "list" && node.id.ends_with(CATEGORIES_SUFFIX)
    })?;
    let mut rows = Vec::new();
    let mut items = Vec::new();
    for id in &list.c {
        let Some(node) = surface.nodes.get(id) else {
            continue;
        };
        if node.k != "item" {
            continue;
        }
        let label = spans_slice_text(node.p.get("label"), true)
            .trim()
            .to_string();
        let value = spans_slice_text(node.p.get("value"), false);
        let Some(tokens) = value
            .split(" · ")
            .next()
            .and_then(super::composer::parse_token_count)
        else {
            continue;
        };
        if label.is_empty() {
            continue;
        }
        let raw = last_segment(&node.id);
        rows.push(ContextReportRow {
            key: camel_case(&raw),
            label,
            tokens,
        });
        // overview.items 回填给 omp 的 activate 事件，必须是节点 id 原样的最后一段；
        // 只有 rows[].key 用驼峰（界面用），见 shared/tsp/context-report.ts listRows。
        items.push(raw);
    }
    let used =
        find_node(surface, &body.id, |node| node.role() == Some(USED_ROLE)).and_then(|node| {
            node.p
                .get("spans")
                .and_then(Value::as_array)
                .and_then(|spans| spans.first())
                .and_then(|span| span.get("t"))
                .and_then(Value::as_str)
                .and_then(super::composer::parse_token_count)
        });
    Some(ParsedRows {
        rows,
        used,
        overview: Some(ContextOverview {
            id: list.id.clone(),
            items,
        }),
    })
}

/// /context 查看器根（概览、分类、单条三种状态都有）。
fn context_viewer<'a>(document: &'a TspDocument) -> Option<(&'a DocSurface, &'a DocNode)> {
    for surface in live_surfaces(document) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        if let Some(root) = find_node(surface, "layer", |node| node.role() == Some(CONTEXT_ROLE)) {
            return Some((surface, root));
        }
    }
    None
}

fn has_context_viewer(document: &TspDocument) -> bool {
    context_viewer(document).is_some()
}

/// 分类视图里的条目：`…/entries` 列表里的 `col`（head + preview）；一类只有一条时 omp 直接打开单条。
fn find_context_category(document: &TspDocument) -> Option<ContextCategoryView> {
    let (surface, root) = context_viewer(document)?;
    if let Some(list) = find_node(surface, &root.id, |node| {
        node.k == "list" && node.id.ends_with("/entries")
    }) {
        let mut entries = Vec::new();
        for node in descendants(surface, list) {
            if node.k != "col" {
                continue;
            }
            let texts: Vec<&DocNode> = node
                .c
                .iter()
                .filter_map(|id| surface.nodes.get(id))
                .filter(|child| child.k == "text")
                .collect();
            let head = texts
                .iter()
                .find(|text| text.id.ends_with("/head"))
                .copied();
            let preview = texts
                .iter()
                .find(|text| text.id.ends_with("/preview"))
                .copied();
            let hint = texts
                .iter()
                .find(|text| text.id.ends_with("/hint"))
                .copied();
            if head.is_none() && preview.is_none() {
                continue;
            }
            let label = head
                .map(|head| entry_label(&node_text(head)))
                .unwrap_or_default();
            let body = match preview {
                Some(preview) => clean_entry_text(&node_text(preview)),
                None => texts
                    .iter()
                    .filter(|text| {
                        head.is_none_or(|head| head.id != text.id)
                            && hint.is_none_or(|hint| hint.id != text.id)
                    })
                    .map(|text| clean_entry_text(&node_text(text)))
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            let open = action_of(node, "dblclick");
            if body.is_empty() && open.is_none() && head.is_none() {
                continue;
            }
            let truncated = hint.is_some_and(|hint| {
                let text = node_text(hint).to_lowercase();
                text.contains("more") || text.contains("view content")
            }) || (body.is_empty() && open.is_some());
            entries.push(ContextEntry {
                label: if label.is_empty() {
                    "Content".into()
                } else {
                    label
                },
                text: if body.is_empty() {
                    head.map(|head| node_text(head)).unwrap_or_default()
                } else {
                    body
                },
                truncated,
                open,
            });
        }
        return Some(ContextCategoryView {
            sf: surface.id.clone(),
            entries,
            back: button_action(surface, root, "back"),
            close: button_action(surface, root, "close"),
        });
    }
    // 一类只有一条：omp 直接进入单条视图，没有 entries 列表。
    let back = button_action(surface, root, "back")?;
    let texts: Vec<String> = descendants(surface, root)
        .into_iter()
        .filter(|node| node.k == "text")
        .map(|node| node_text(node).trim().to_string())
        .filter(|text| !text.is_empty())
        .collect();
    if texts.is_empty() {
        return None;
    }
    Some(ContextCategoryView {
        sf: surface.id.clone(),
        entries: vec![ContextEntry {
            label: entry_label(&texts[0]),
            text: texts[1..].join("\n\n"),
            truncated: false,
            open: None,
        }],
        back: Some(back),
        close: button_action(surface, root, "close"),
    })
}

/// 单条视图（分类里的一条被 `open-entry` 打开后）：`entry-<id>` 那个 col 下的全部文字。
fn find_context_entry(document: &TspDocument) -> Option<ContextEntryView> {
    let (surface, root) = context_viewer(document)?;
    let entry = descendants(surface, root).into_iter().find(|node| {
        node.k == "col" && (node.id.starts_with("entry-") || node.id.contains("/entry-"))
    })?;
    let mut lines = Vec::new();
    for child in &entry.c {
        collect_entry_lines(surface, child, &mut lines);
    }
    let text = lines.join("\n").trim().to_string();
    if text.is_empty() {
        return None;
    }
    Some(ContextEntryView {
        id: entry.id.clone(),
        sf: surface.id.clone(),
        label: entry_label(lines.first().map(String::as_str).unwrap_or_default()),
        text,
        back: button_action(surface, root, "back"),
        close: button_action(surface, root, "close"),
    })
}

fn collect_entry_lines(surface: &DocSurface, id: &str, lines: &mut Vec<String>) {
    let Some(node) = surface.nodes.get(id) else {
        return;
    };
    if node.k == "text" {
        let text = clean_entry_text(&node_text(node));
        if !text.is_empty() {
            lines.push(text);
        }
        return;
    }
    // 按钮文案（Back / Close / Copy）不算条目正文。
    if node.k == "button" || node.role() == Some(BUTTON_ROLE) {
        return;
    }
    for child in &node.c {
        collect_entry_lines(surface, child, lines);
    }
}

/// `[System Block 1] 3,623 tokens` / `[X] 1 token` → 方括号里的名称；别的标题原样。
fn entry_label(text: &str) -> String {
    let text = text.trim();
    let re = Regex::new(r"^\[(.+?)\]\s+[\d,]+ tokens?$").ok();
    match re.and_then(|re| re.captures(text)) {
        Some(caps) => caps[1].to_string(),
        None => text.to_string(),
    }
}

/// omp 的条目预览缩进两格：去掉每行开头的两个空格，保留换行。
fn clean_entry_text(text: &str) -> String {
    text.lines()
        .map(|line| line.strip_prefix("  ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn expand_context_entries(
    session: &TspSession,
    view: &ContextCategoryView,
    deadline: Instant,
) -> Vec<ContextDetailEntry> {
    let mut entries = Vec::new();
    for entry in &view.entries {
        let Some(open) = &entry.open else {
            entries.push(preview_entry(entry));
            continue;
        };
        if !entry.truncated || Instant::now() >= deadline {
            entries.push(preview_entry(entry));
            continue;
        }
        session
            .send_event(json!({ "ev": "action", "sf": view.sf, "id": open.id, "act": open.act }));
        // 连续 open-entry 时 omp 可能还停在上一条；只接受 id 对得上的单条视图，避免把上一条全文重复读给下一条。
        let expected = format!("entry-{}", last_segment(&open.id));
        match session.wait_for(
            move |document| {
                find_context_entry(document).filter(|full| full.id.ends_with(&expected))
            },
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not open the context entry",
        ) {
            Ok(full) => {
                let clipped = full.text.chars().count() > DETAIL_TEXT_MAX_CHARS;
                let text = if clipped {
                    format!(
                        "{}\n…",
                        full.text
                            .chars()
                            .take(DETAIL_TEXT_MAX_CHARS)
                            .collect::<String>()
                    )
                } else {
                    full.text.clone()
                };
                entries.push(ContextDetailEntry {
                    label: entry.label.clone(),
                    text,
                    truncated: clipped,
                });
                let Some(back) = &full.back else {
                    continue;
                };
                session.send_event(
                    json!({ "ev": "action", "sf": full.sf, "id": back.id, "act": back.act }),
                );
                let _ = session.wait_for(
                    find_context_category,
                    Duration::from_millis(CONFIRM_TIMEOUT_MS),
                    "omp did not return to the context category",
                );
                std::thread::sleep(Duration::from_millis(DETAIL_SETTLE_MS));
            }
            Err(_) => {
                entries.push(ContextDetailEntry {
                    label: entry.label.clone(),
                    text: entry.text.clone(),
                    truncated: true,
                });
                back_to_category(session);
                std::thread::sleep(Duration::from_millis(DETAIL_SETTLE_MS));
            }
        }
    }
    entries
}

fn preview_entry(entry: &ContextEntry) -> ContextDetailEntry {
    ContextDetailEntry {
        label: entry.label.clone(),
        text: entry.text.clone(),
        truncated: entry.truncated,
    }
}

/// 单条视图没退回分类视图时尽力退回去：后面的条目还得靠分类视图里的 open-entry。
fn back_to_category(session: &TspSession) {
    let Some((sf, back)) = session
        .probe(|document| {
            let category = find_context_category(document);
            let entry = find_context_entry(document);
            let back = category
                .as_ref()
                .and_then(|category| category.back.clone())
                .or_else(|| entry.as_ref().and_then(|entry| entry.back.clone()))?;
            let sf = category
                .map(|category| category.sf)
                .or_else(|| entry.map(|entry| entry.sf))?;
            Some((sf, back))
        })
        .ok()
        .flatten()
    else {
        return;
    };
    session.send_event(json!({ "ev": "action", "sf": sf, "id": back.id, "act": back.act }));
    let _ = session.wait_for(
        find_context_category,
        Duration::from_millis(CONFIRM_TIMEOUT_MS),
        "omp did not return to the context category",
    );
}

// ───── TaskCommand → 斜杠文本 ─────

/// `TaskCommand`（渲染进程已校验过的 JSON）→ omp 的 `/命令` 文本。不认识的命令明确报错。
pub fn task_command_text(cmd: &Value) -> Result<String, String> {
    let kind = cmd
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "task command needs a kind".to_string())?;
    let text = |name: &str| -> Result<String, String> {
        cmd.get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("task command {kind} needs {name}"))
    };
    let flag = |name: &str| -> Result<bool, String> {
        cmd.get(name)
            .and_then(Value::as_bool)
            .ok_or_else(|| format!("task command {kind} needs {name}"))
    };
    Ok(match kind {
        "toggle" => {
            let name = text("name")?;
            let slash = match name.as_str() {
                "skillful" => "skillful",
                "extendedContext" => "extended-context",
                "computer" => "computer",
                "advisor" => "advisor",
                "fast" => "fast",
                "slow" => "slow",
                other => return Err(format!("unknown toggle {other}")),
            };
            format!("/{slash} {}", if flag("on")? { "on" } else { "off" })
        }
        "pin" => "/pin".into(),
        "trace" => "/trace".into(),
        "retry" => "/retry".into(),
        "compact" => "/compact".into(),
        "jobsKill" => {
            let id = text("id")?;
            if id.is_empty() || id.chars().any(char::is_control) {
                return Err("task command jobsKill needs a job id".into());
            }
            format!("/jobs kill {id}")
        }
        "reloadPlugins" => "/reload-plugins".into(),
        "dirs" => "/dirs".into(),
        "addDir" => format!("/add-dir {}", line_arg(&text("path")?, "path")?),
        "removeDir" => format!("/remove-dir {}", line_arg(&text("path")?, "path")?),
        "modelPreset" => {
            let op = text("op")?;
            match op.as_str() {
                "list" | "clear" => format!("/modelpreset {op}"),
                "save" | "switch" | "delete" => {
                    format!("/modelpreset {op} {}", preset_name(&op, &text("name")?)?)
                }
                other => return Err(format!("unknown model preset op {other}")),
            }
        }
        "browserMode" => {
            let mode = text("mode")?;
            if mode != "headless" && mode != "visible" {
                return Err(format!("unknown browser mode {mode}"));
            }
            format!("/browser {mode}")
        }
        "prewalk" => match text("op")?.as_str() {
            "arm" => "/prewalk".into(),
            "restart" => "/prewalk restart".into(),
            "off" => "/prewalk off".into(),
            other => return Err(format!("unknown prewalk op {other}")),
        },
        "todo" => todo_text(cmd, kind)?,
        "handoff" => "/handoff".into(),
        "plan" => "/plan".into(),
        "planReview" => "/plan-review".into(),
        "vibe" => "/vibe".into(),
        "loopStop" => "/loop".into(),
        "loopStart" => loop_start_text(cmd)?,
        other => return Err(format!("unknown task command {other}")),
    })
}

fn line_arg(value: &str, label: &str) -> Result<String, String> {
    if value.trim().is_empty()
        || crate::commands::arg::utf16_len(value) > 4096
        || value.chars().any(char::is_control)
    {
        return Err(format!("{label} must be a non-empty single-line string"));
    }
    Ok(value.to_string())
}

fn preset_name(op: &str, value: &str) -> Result<String, String> {
    if op == "save" {
        let re = Regex::new(r"^[A-Za-z][A-Za-z0-9_-]{0,99}$").expect("static regex");
        if !re.is_match(value) {
            return Err(
                "preset name must start with a letter, then letters, digits, _ or -".into(),
            );
        }
        return Ok(value.to_string());
    }
    if value.is_empty()
        || crate::commands::arg::utf16_len(value) > 200
        || value.chars().any(|ch| ch.is_control())
        || value.chars().any(|ch| ch.is_whitespace() && ch != ' ')
        || value.starts_with(' ')
        || value.ends_with(' ')
        || value.contains("  ")
    {
        return Err("preset name must be words separated by single spaces".into());
    }
    Ok(value.to_string())
}

/// omp 把 `/todo append` 的参数按空白切成词（`"…"` 里的空白不切，`\` 转义下一个字符），所以阶段和任务整个加引号。
fn quote_todo_word(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn todo_text(cmd: &Value, kind: &str) -> Result<String, String> {
    let op = cmd
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("task command {kind} needs op"))?;
    match op {
        "start" => {
            let target = cmd
                .get("target")
                .and_then(Value::as_str)
                .ok_or_else(|| "task command todo start needs target".to_string())?;
            Ok(format!(
                "/todo start {}",
                line_arg(target.trim(), "target")?
            ))
        }
        "append" => {
            let task = cmd
                .get("task")
                .and_then(Value::as_str)
                .ok_or_else(|| "task command todo append needs task".to_string())?;
            let task = quote_todo_word(line_arg(task.trim(), "task")?.as_str());
            match cmd.get("phase").and_then(Value::as_str) {
                Some(phase) => Ok(format!(
                    "/todo append {} {task}",
                    quote_todo_word(line_arg(phase.trim(), "phase")?.as_str())
                )),
                None => Ok(format!("/todo append {task}")),
            }
        }
        "done" | "drop" | "rm" => match cmd.get("target").and_then(Value::as_str) {
            Some(target) => Ok(format!("/todo {op} {}", line_arg(target.trim(), "target")?)),
            None => Ok(format!("/todo {op}")),
        },
        other => Err(format!("unknown todo op {other}")),
    }
}

fn loop_limit_ok(limit: &str) -> bool {
    let re = Regex::new(r"^(?:\d{1,6}|(?:\d{1,6}[smh])+)$").expect("static regex");
    re.is_match(limit)
}

/// omp 用 shell 的切词规则读 `--while` / `--until` 后面的命令：没有单引号时用单引号包，
/// 有单引号时用双引号包并转义 `\` `"` `$` `` ` ``。
fn quote_loop_command(command: &str) -> String {
    if command.contains('\'') {
        let mut escaped = String::with_capacity(command.len() + 2);
        escaped.push('"');
        for ch in command.chars() {
            if matches!(ch, '\\' | '"' | '$' | '`') {
                escaped.push('\\');
            }
            escaped.push(ch);
        }
        escaped.push('"');
        escaped
    } else {
        format!("'{command}'")
    }
}

fn loop_start_text(cmd: &Value) -> Result<String, String> {
    let mut parts = vec!["/loop".to_string()];
    let limit = cmd.get("limit").and_then(Value::as_str);
    if let Some(limit) = limit {
        if !loop_limit_ok(limit) {
            return Err("limit must be a count (10) or a duration (90s, 10m, 1h30m)".into());
        }
        parts.push(limit.to_string());
    }
    if let Some(condition) = cmd.get("condition") {
        let until = condition
            .get("until")
            .and_then(Value::as_bool)
            .ok_or_else(|| "task command loopStart needs condition.until".to_string())?;
        let command = condition
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| "task command loopStart needs condition.command".to_string())?;
        let command = line_arg(command.trim(), "condition.command")?;
        if crate::commands::arg::utf16_len(&command) > 500 {
            return Err("condition.command must be at most 500 characters".into());
        }
        parts.push(if until {
            "--until".into()
        } else {
            "--while".into()
        });
        parts.push(quote_loop_command(&command));
    }
    if let Some(prompt) = cmd.get("prompt").and_then(Value::as_str) {
        let prompt = line_arg(prompt.trim(), "prompt")?;
        if prompt.starts_with('-')
            || (limit.is_none()
                && !cmd.get("condition").is_some_and(|c| !c.is_null())
                && prompt.starts_with(|ch: char| ch.is_ascii_digit()))
        {
            return Err(
                "prompt must not start with '-' (or with a digit when no count, duration or condition is given)"
                    .into(),
            );
        }
        parts.push(prompt);
    }
    Ok(parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn replay_lines(jsonl: &str, lines: usize) -> TspDocument {
        let mut document = TspDocument::new();
        for line in jsonl.lines().take(lines) {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(body) = value.get("body").cloned() else {
                continue;
            };
            match value.get("verb").and_then(Value::as_str) {
                Some("o") => {
                    document.apply(&super::super::document::DocMessage::Open(body));
                }
                Some("f") => {
                    document.apply(&super::super::document::DocMessage::Frame(body));
                }
                Some("x") => {
                    document.apply(&super::super::document::DocMessage::Close(body));
                }
                _ => {}
            }
        }
        document
    }

    fn replay(jsonl: &str) -> TspDocument {
        replay_lines(jsonl, usize::MAX)
    }

    const CONTEXT_18_12: &str = include_str!("../../../fixtures/tsp/context-report.jsonl");
    const CONTEXT_18_13: &str = include_str!("../../../fixtures/tsp/context-report-18.13.jsonl");
    const COMPACT_OK: &str = include_str!("../../../fixtures/tsp/compact-ok.jsonl");
    const COMPACT_ERROR: &str = include_str!("../../../fixtures/tsp/compact-error.jsonl");
    const PICKER: &str = include_str!("../../../fixtures/tsp/picker.jsonl");

    #[test]
    fn reads_context_report_rows() {
        let document = replay_lines(CONTEXT_18_12, 11);
        assert!(has_context_viewer(&document));
        let report = find_context_report(&document).expect("report");
        assert_eq!(report.sf, "s:1");
        assert!(report.close.is_some());
        let row = |key: &str| {
            report
                .report
                .rows
                .iter()
                .find(|row| row.key == key)
                .unwrap_or_else(|| panic!("missing row {key}"))
                .tokens
        };
        assert_eq!(row("systemPrompt"), 2_958);
        assert_eq!(row("systemTools"), 4_543);
        assert_eq!(row("skills"), 549);
        assert_eq!(row("free"), 161_835);
        assert_eq!(report.report.used, 2_958 + 4_543 + 115 + 549);
        assert_eq!(report.report.window, Some(200_000));
        let overview = report.overview.expect("overview");
        assert!(overview.items.contains(&"free".to_string()));
    }

    #[test]
    fn adjusts_context_report_window_to_fresh_model_window() {
        let document = replay_lines(CONTEXT_18_12, 11);
        let mut report = find_context_report(&document).expect("report").report;
        adjust_context_report_window(&mut report, Some(400_000));
        assert_eq!(report.window, Some(400_000));
        let free = report
            .rows
            .iter()
            .find(|row| row.key == "free")
            .expect("free row")
            .tokens;
        let buffer: u64 = report
            .rows
            .iter()
            .filter(|row| row.key == "buffer")
            .map(|row| row.tokens)
            .sum();
        assert_eq!(free, 400_000 - report.used - buffer);

        let unchanged = report.clone();
        adjust_context_report_window(&mut report, Some(400_000));
        assert_eq!(report, unchanged);
    }

    #[test]
    fn reads_context_report_18_13_rows() {
        let document = replay_lines(CONTEXT_18_13, 10);
        let report = find_context_report(&document).expect("report");
        let key = |name: &str| report.report.rows.iter().any(|row| row.key == name);
        assert!(key("systemPrompt"));
        assert!(key("builtInTools"));
        assert!(key("free"));
        assert_eq!(report.report.used, 8_200);
        assert!(report
            .report
            .window
            .is_some_and(|window| window > report.report.used));
    }

    #[test]
    fn skips_context_breakdown_rows() {
        assert!(is_context_breakdown("toolOutput/tool-0"));
        assert!(is_context_breakdown("toolOutput%2Ftool-0"));
        assert!(is_context_breakdown("toolCalls/call-1"));
        assert!(is_context_breakdown("toolCalls%2Fcall-1"));
        assert!(!is_context_breakdown("toolOutput"));
        assert!(!is_context_breakdown("messages"));
    }

    #[test]
    fn recognises_terminal_compaction_notices() {
        assert!(compaction_terminal_notice(
            "Nothing to compact (session too small)"
        ));
        assert!(compaction_terminal_notice("Already compacted"));
        assert!(compaction_terminal_notice(
            "Soft compaction failed: model unavailable"
        ));
        assert!(compaction_terminal_notice(
            "/compact snapcompact does not take focus instructions."
        ));
        assert!(!compaction_terminal_notice(
            "remote compaction is unavailable for local/x; trying the next preferred method"
        ));
        assert!(!compaction_terminal_notice(
            "Snapcompact produced too much standing image payload; trying the next preferred compaction method."
        ));
    }

    #[test]
    fn recognises_compaction_outcomes() {
        let before = replay_lines(COMPACT_OK, 784);
        let mark = compaction_mark(&before);
        assert!(compaction_outcome(&before, &mark).is_none());
        let after = replay_lines(COMPACT_OK, 785);
        assert!(matches!(
            compaction_outcome(&after, &mark),
            Some(CompactionOutcome::Ok)
        ));

        let before = replay_lines(COMPACT_ERROR, 10);
        let mark = compaction_mark(&before);
        let after = replay_lines(COMPACT_ERROR, 11);
        match compaction_outcome(&after, &mark) {
            Some(CompactionOutcome::Failed(text)) => assert!(text.contains("Compaction failed")),
            _ => panic!("expected a compaction failure"),
        }
    }

    #[test]
    fn maps_task_commands_to_slash_text() {
        assert_eq!(
            task_command_text(&json!({"kind":"toggle","name":"fast","on":true})).unwrap(),
            "/fast on"
        );
        assert_eq!(
            task_command_text(&json!({"kind":"toggle","name":"extendedContext","on":false}))
                .unwrap(),
            "/extended-context off"
        );
        assert_eq!(
            task_command_text(&json!({"kind":"compact"})).unwrap(),
            "/compact"
        );
        assert_eq!(
            task_command_text(&json!({"kind":"retry"})).unwrap(),
            "/retry"
        );
        assert_eq!(
            task_command_text(&json!({"kind":"jobsKill","id":"bg_1"})).unwrap(),
            "/jobs kill bg_1"
        );
        assert_eq!(
            task_command_text(&json!({"kind":"addDir","path":"C:/work"})).unwrap(),
            "/add-dir C:/work"
        );
        assert_eq!(
            task_command_text(&json!({"kind":"todo","op":"append","phase":"Alpha","task":"do it"}))
                .unwrap(),
            "/todo append \"Alpha\" \"do it\""
        );
        assert_eq!(
            task_command_text(&json!({"kind":"todo","op":"done"})).unwrap(),
            "/todo done"
        );
        assert_eq!(
            task_command_text(&json!({"kind":"loopStart","limit":"10","condition":{"until":true,"command":"echo ok"},"prompt":"go"}))
                .unwrap(),
            "/loop 10 --until 'echo ok' go"
        );
        assert_eq!(
            task_command_text(
                &json!({"kind":"loopStart","condition":{"until":false,"command":"echo 'x'"}})
            )
            .unwrap(),
            "/loop --while \"echo 'x'\""
        );
        assert_eq!(
            task_command_text(&json!({"kind":"modelPreset","op":"switch","name":"my preset"}))
                .unwrap(),
            "/modelpreset switch my preset"
        );
        assert_eq!(
            task_command_text(&json!({"kind":"modelPreset","op":"clear"})).unwrap(),
            "/modelpreset clear"
        );
        assert!(
            task_command_text(&json!({"kind":"modelPreset","op":"save","name":"my preset"}))
                .is_err()
        );
        assert!(task_command_text(&json!({"kind":"bogus"})).is_err());
        assert!(task_command_text(&json!({"kind":"addDir","path":"  "})).is_err());
        assert!(task_command_text(&json!({"kind":"toggle","name":"nope","on":true})).is_err());
    }

    #[test]
    fn reads_context_category_and_entry_views() {
        let mut document = TspDocument::new();
        document.apply(&super::super::document::DocMessage::Open(
            json!({"id":"s:1","mode":"inline","title":"omp","role":"omp.session"}),
        ));
        document.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":1,
            "ops":[["add","layer","s:1",null,{"id":"layer","k":"col","p":{}}]]
        })));
        document.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":2,
            "ops":[["add","ctx","layer",null,{
                "id":"ctx","k":"col","p":{"role":"omp.context"},
                "c":[
                    {"id":"ctx/entries","k":"list","p":{},"c":[
                        {"id":"ctx/entries/e1","k":"col","p":{"actions":{"dblclick":"open-entry"}},"c":[
                            {"id":"ctx/entries/e1/head","k":"text","p":{"text":"[System Block 1] 3,623 tokens"}},
                            {"id":"ctx/entries/e1/preview","k":"text","p":{"text":"  hello\n  world"}},
                            {"id":"ctx/entries/e1/hint","k":"text","p":{"text":"1 more"}}
                        ]}
                    ]},
                    {"id":"ctx/back","k":"button","p":{"role":"omp.btn","actions":{"click":"back"},"text":"Back"}},
                    {"id":"ctx/close","k":"button","p":{"role":"omp.btn","actions":{"click":"close"},"text":"Close"}}
                ]
            }]]
        })));
        assert!(has_context_viewer(&document));
        let view = find_context_category(&document).expect("category view");
        assert_eq!(view.sf, "s:1");
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].label, "System Block 1");
        assert_eq!(view.entries[0].text, "hello\nworld");
        assert!(view.entries[0].truncated);
        assert_eq!(
            view.entries[0].open.as_ref().map(|open| open.act.as_str()),
            Some("open-entry")
        );
        assert_eq!(
            view.back.as_ref().map(|back| back.act.as_str()),
            Some("back")
        );
        assert_eq!(
            view.close.as_ref().map(|close| close.act.as_str()),
            Some("close")
        );

        document.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":3,
            "ops":[
                ["del","ctx/entries"],
                ["add","ctx/entry-e1","ctx",null,{
                    "id":"ctx/entry-e1","k":"col","p":{},
                    "c":[
                        {"id":"ctx/entry-e1/t1","k":"text","p":{"text":"  [System Block 1] 3,623 tokens"}},
                        {"id":"ctx/entry-e1/t2","k":"text","p":{"text":"  hello\n  world"}},
                        {"id":"ctx/entry-e1/back","k":"button","p":{"role":"omp.btn","actions":{"click":"back"},"text":"Back"}}
                    ]
                }]
            ]
        })));
        let entry = find_context_entry(&document).expect("entry view");
        assert_eq!(entry.label, "System Block 1");
        assert_eq!(entry.text, "[System Block 1] 3,623 tokens\nhello\nworld");
    }

    #[test]
    fn waits_for_picker_catalog_refresh_before_accepting_model() {
        let open = replay_lines(PICKER, 17);
        let stale = find_picker(&open).expect("picker");
        let target = "newprovider/new-model";
        assert!(!stale.items.iter().any(|item| item == target));
        let mut refreshed = stale.clone();
        refreshed.id = "p2".to_string();
        refreshed.items.push(target.to_string());
        let mut waits = 0;
        let resolved = ensure_model_picker(target, stale, || {
            waits += 1;
            Some(refreshed.clone())
        })
        .expect("refreshed picker");
        assert_eq!(waits, 1);
        assert_eq!(resolved.id, "p2");
    }

    #[test]
    fn reports_model_unavailable_when_picker_never_lists_it() {
        let open = replay_lines(PICKER, 17);
        let stale = find_picker(&open).expect("picker");
        let error =
            ensure_model_picker("newprovider/missing", stale.clone(), || Some(stale.clone()))
                .expect_err("still unavailable");
        assert_eq!(error, "model newprovider/missing is not available in omp");
    }

    #[test]
    fn model_switch_accepts_same_display_name_when_picker_closes() {
        let doc = replay_lines(PICKER, 17);
        let picker = find_picker(&doc).expect("picker");
        let errors = error_lines(&doc);
        let replies = HashSet::new();
        let name_before = derive_composer_info(&doc).and_then(|info| info.model_name);
        let marker = "Session-only model: deepseek/deepseek-v4-flash";
        assert!(
            model_switch_outcome(&doc, marker, name_before.as_deref(), &errors, &replies).is_none()
        );

        let mut closed = doc.clone();
        closed.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":99,"ops":[["del", picker.id]]
        })));
        let outcome =
            model_switch_outcome(&closed, marker, name_before.as_deref(), &errors, &replies)
                .expect("picker closed without an error");
        assert!(matches!(outcome, ModelOutcome::Settled(Ok(()))));
    }

    #[test]
    fn model_switch_waits_for_compaction_then_accepts_without_renaming() {
        let doc = replay_lines(PICKER, 17);
        let picker = find_picker(&doc).expect("picker");
        let errors = error_lines(&doc);
        let replies = HashSet::new();
        let name_before = derive_composer_info(&doc).and_then(|info| info.model_name);
        let marker = "Session-only model: deepseek/deepseek-v4-flash";
        let mut compacting = doc.clone();
        compacting.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":99,"ops":[
                ["del", picker.id],
                ["add","compact","dock",null,{
                    "id":"compact","k":"row","p":{"role":"omp.working"},
                    "c":[{"id":"compact/progress","k":"progress","p":{}}]
                }]
            ]
        })));
        let outcome = model_switch_outcome(
            &compacting,
            marker,
            name_before.as_deref(),
            &errors,
            &replies,
        )
        .expect("compaction is observed");
        assert!(matches!(outcome, ModelOutcome::Compacting));

        let mut done = compacting.clone();
        done.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":100,"ops":[["del","compact"]]
        })));
        let outcome =
            model_switch_outcome(&done, marker, name_before.as_deref(), &errors, &replies)
                .expect("compaction finished");
        assert!(matches!(outcome, ModelOutcome::Settled(Ok(()))));
    }

    #[test]
    fn model_switch_reports_new_error_line_even_while_picker_is_open() {
        let mut doc = replay_lines(PICKER, 17);
        let errors = error_lines(&doc);
        let replies = HashSet::new();
        let name_before = derive_composer_info(&doc).and_then(|info| info.model_name);
        doc.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":99,"ops":[
                ["add","errbox","main",null,{
                    "id":"errbox","k":"row","p":{"role":"omp.notice.error"},
                    "c":[
                        {"id":"errbox.0","k":"icon","p":{"name":"error"}},
                        {"id":"errbox.1","k":"text","p":{"spans":[{"t":"No API key for provider/model"}]}}
                    ]
                }]
            ]
        })));
        let outcome = model_switch_outcome(
            &doc,
            "Session-only model: provider/model",
            name_before.as_deref(),
            &errors,
            &replies,
        )
        .expect("error settles");
        assert!(
            matches!(outcome, ModelOutcome::Settled(Err(message)) if message.contains("No API key"))
        );
    }

    #[test]
    fn accepts_picker_immediately_when_model_is_already_listed() {
        let open = replay_lines(PICKER, 17);
        let picker = find_picker(&open).expect("picker");
        let target = picker.items[0].clone();
        let resolved = ensure_model_picker(&target, picker.clone(), || {
            panic!("refresh must not be waited for when the first frame has the model")
        })
        .expect("first frame");
        assert_eq!(resolved, picker);
    }

    #[test]
    fn fresh_replies_matches_notice_rows_and_filters_existing_ones() {
        let mut document = TspDocument::new();
        document.apply(&super::super::document::DocMessage::Open(
            json!({"id":"s:1","mode":"inline","title":"omp","role":"omp.session"}),
        ));
        document.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":1,
            "ops":[
                ["add","main","s:1",null,{"id":"main","k":"col"}],
                ["add","ok","main",null,{"id":"ok","k":"row","p":{"role":"omp.notice.info"}}],
                ["add","ok/t","ok",null,{"id":"ok/t","k":"text","p":{"text":"Resumed run-1"}}],
                ["add","bad","main",null,{"id":"bad","k":"row","p":{"role":"omp.notice.warning"}}],
                ["add","bad/t","bad",null,{"id":"bad/t","k":"text","p":{"text":"Resume not available for run-2 yet"}}]
            ]
        })));
        let fresh = fresh_replies(&document, &HashSet::new());
        assert_eq!(fresh.len(), 2);
        assert_eq!(fresh[0].tone, ReplyTone::Info);
        assert!(is_refusal(&fresh[1]));
        let mark = reply_mark(&document);
        assert!(fresh_replies(&document, &mark).is_empty());
    }

    #[test]
    fn recognises_model_preset_success_replies() {
        assert!(model_preset_done("Switched to preset work"));
        assert!(model_preset_done("Left model preset"));
        assert!(model_preset_done("Saved model preset \"work\""));
        assert!(model_preset_done("Deleted model preset work"));
        assert!(!model_preset_done(
            "Saved model preset \"work\" (overridden by project config)"
        ));
        assert!(!model_preset_done("Unknown preset work"));
    }

    const HUB_STEER: &str = include_str!("../../../fixtures/tsp/hub-steer.jsonl");

    #[test]
    fn sent_message_is_counted_for_delivery_confirmation() {
        let before = replay_lines(HUB_STEER, 168);
        let after = replay_lines(HUB_STEER, 171);
        let queued_before = super::super::queue::queue_items(&before).len();
        assert!(
            user_message_count(&after) > user_message_count(&before),
            "the user message card added by send must increase the count"
        );
        assert!(!message_delivery_observed(
            &before,
            user_message_count(&before),
            queued_before
        ));
        assert!(message_delivery_observed(
            &after,
            user_message_count(&before),
            queued_before
        ));
    }

    #[test]
    fn reads_replies_from_replay() {
        let document = replay(PICKER);
        let replies = crate::tsp::command_reply::command_replies(&document);
        assert!(replies
            .iter()
            .any(|reply| reply.text.starts_with("Session-only model:")));
    }

    #[test]
    fn goal_pause_and_todo_success_settle_without_a_reply() {
        let fixture = include_str!("../../../fixtures/tsp/status-replies-19.jsonl");
        let mut saw_active = false;
        let mut saw_paused = false;
        for lines in 1..=fixture.lines().count() {
            let document = replay_lines(fixture, lines);
            if goal_settled(&document, true) {
                assert!(!goal_settled(&document, false));
                saw_paused = true;
                break;
            }
            saw_active |= goal_settled(&document, false);
        }
        assert!(saw_active);
        assert!(saw_paused);
        assert!(goal_settled(&replay(fixture), true));
        let empty = TspDocument::new();
        let phases = crate::tsp::facts::todo_phases(&empty);
        assert_eq!(todo_outcome(&empty, &HashSet::new(), &[], &phases), None);
        let mut started = empty.clone();
        started.apply(&super::super::document::DocMessage::Open(
            json!({"id":"s:1","mode":"inline","title":"omp","role":"omp.session"}),
        ));
        started.apply(&super::super::document::DocMessage::Frame(json!({
            "sf":"s:1","s":1,
            "ops":[
                ["add","main","s:1",null,{"id":"main","k":"col"}],
                ["add","dock","s:1",null,{"id":"dock","k":"col"}],
                ["add","todo","dock",null,{"id":"todo","k":"checklist","p":{
                    "role":"omp.hud.todo",
                    "phases":[{"title":"Alpha","items":[{"text":"First task","status":"active"}]}]
                }}]
            ]
        })));
        assert_eq!(
            todo_outcome(&started, &HashSet::new(), &[], &phases),
            Some(Ok(String::new()))
        );
    }

    #[test]
    fn parses_slow_mode_toasts() {
        assert_eq!(slow_mode_enabled("Slow mode on: 2x"), Some(true));
        assert_eq!(slow_mode_enabled("Slow mode off"), Some(false));
        assert_eq!(slow_mode_enabled("Fast mode enabled"), None);
    }

    #[test]
    fn camel_cases_context_keys() {
        assert_eq!(camel_case("built-in-tools"), "builtInTools");
        assert_eq!(camel_case("system-prompt"), "systemPrompt");
        assert_eq!(camel_case("messages"), "messages");
    }

    #[test]
    fn labels_context_entries() {
        assert_eq!(
            entry_label("[System Block 1] 3,623 tokens"),
            "System Block 1"
        );
        assert_eq!(entry_label("plain title"), "plain title");
    }
}

/// 把 omp 的模型选择器关掉，并等它真的从文档里消失：调用方随后会放开隐藏标记，不能让它闪出来。
fn close_model_picker(session: &TspSession) {
    session.send_keys(ESC_KEY.to_string());
    let _ = session.wait_for(
        |document| find_picker(document).is_none().then_some(()),
        Duration::from_millis(1_500),
        "omp did not close the model picker",
    );
}

/// 选中的选择器必须是已经列出目标模型的那一帧。第一帧没有目标模型时，等 omp 的异步目录刷新；
/// 刷新后仍没有才判定模型不可用。
fn ensure_model_picker(
    id: &str,
    initial: Picker,
    wait_refresh: impl FnOnce() -> Option<Picker>,
) -> Result<Picker, String> {
    if initial.items.iter().any(|item| item == id) {
        return Ok(initial);
    }
    wait_refresh()
        .filter(|picker| picker.items.iter().any(|item| item == id))
        .ok_or_else(|| format!("model {id} is not available in omp"))
}

/// `/goal pause|resume` 成功时可能不回话，只看输入框上的目标事实行有没有变成预期状态（19.x）。
fn goal_settled(document: &TspDocument, paused: bool) -> bool {
    let Some(Some(fact)) = crate::tsp::goal::derive_goal_fact(document) else {
        return false;
    };
    if paused {
        fact.status == "paused"
    } else {
        fact.status != "paused"
    }
}

/// `/todo` 的结局：新 error 行 = 失败；新回话 = 成功（拒绝行 = 失败）；19.6.1 成功不回话、只改 HUD 待办 = 成功（""）。
fn todo_outcome(
    document: &TspDocument,
    replies_before: &HashSet<String>,
    errors_before: &[(String, String)],
    phases_before: &[Value],
) -> Option<Result<String, String>> {
    if let Some(error) = new_error_line(document, errors_before) {
        return Some(Err(error));
    }
    if let Some(reply) = fresh_replies(document, replies_before).into_iter().next() {
        return Some(if is_refusal(&reply) {
            Err(reply.text)
        } else {
            Ok(reply.text)
        });
    }
    (crate::tsp::facts::todo_phases(document) != phases_before).then(|| Ok(String::new()))
}

fn goal_paused(text: &str) -> bool {
    text.to_ascii_lowercase().starts_with("goal mode paused")
}

fn goal_resumed(text: &str) -> bool {
    text.to_ascii_lowercase().starts_with("goal mode resumed")
}

/// `/goal <文字>` 的输入框一行一条命令：换行折成空格（目标文字本来就是一句话的任务描述）。
fn normalize_goal_objective(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if !ch.is_whitespace() {
            out.push(ch);
            continue;
        }
        let mut run = String::from(ch);
        while let Some(&next) = chars.peek() {
            if !next.is_whitespace() {
                break;
            }
            run.push(next);
            chars.next();
        }
        if run.contains('\n') {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push_str(&run);
        }
    }
    out.trim().to_string()
}

#[derive(Clone, Debug)]
struct TreePicker {
    sf: String,
    id: String,
    items: Vec<String>,
    actions: Vec<String>,
    tabs: Vec<String>,
}

fn ids_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn find_tree_picker(doc: &TspDocument) -> Option<TreePicker> {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        let Some(node) = find_node(surface, "layer", |node| {
            node.k == "picker" && node.p.get("layout").and_then(Value::as_str) == Some("tree")
        }) else {
            continue;
        };
        return Some(TreePicker {
            sf: surface.id.clone(),
            id: node.id.clone(),
            items: ids_of(node.p.get("items")),
            actions: ids_of(node.p.get("actions")),
            tabs: ids_of(node.p.get("tabs")),
        });
    }
    None
}

/// omp 的 "Summarize branch?" 确认（items 固定 0/1/2；0 = 不摘要）。
fn find_summary_picker(doc: &TspDocument) -> Option<(String, String)> {
    for surface in live_surfaces(doc) {
        if !surface.nodes.contains_key("layer") {
            continue;
        }
        let Some(node) = find_node(surface, "layer", |node| {
            node.k == "picker"
                && node.p.get("title").and_then(Value::as_str) == Some("Summarize branch?")
                && ids_of(node.p.get("items")).join(",") == "0,1,2"
        }) else {
            continue;
        };
        return Some((surface.id.clone(), node.id.clone()));
    }
    None
}

/// 树选择器里的标签输入框（`select` 一个条目再 `action label` 后出现）。
#[derive(Clone, Debug)]
struct TreeLabelInput {
    sf: String,
    picker_id: String,
    id: String,
    text: String,
}

fn find_tree_label_input(doc: &TspDocument) -> Option<TreeLabelInput> {
    let picker = find_tree_picker(doc)?;
    if !picker.actions.iter().any(|action| action == "label-save") {
        return None;
    }
    let surface = doc.surfaces.get(&picker.sf)?;
    let input = find_node(surface, &picker.id, |node| node.k == "input")?;
    Some(TreeLabelInput {
        sf: picker.sf.clone(),
        picker_id: picker.id.clone(),
        id: input.id.clone(),
        text: input
            .p
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// `before`（回溯前记下的回话）之后 omp 回了 "Navigated to selected point"（回溯完成的信号之一；输入框预填可能晚一帧）。
fn has_navigated(doc: &TspDocument, before: &HashSet<String>) -> bool {
    fresh_replies(doc, before)
        .iter()
        .any(|reply| reply.text.starts_with("Navigated to selected point"))
}

/// 回溯完成后等 omp 的输入框预填/toast 的上限（等不到不算失败）。
const NAVIGATION_SETTLE_MS: u64 = 1_500;
/// 回溯时让 omp 摘要被放弃的分支：要调一次模型，实测约 10 秒，留足余量。
const SUMMARY_TIMEOUT_MS: u64 = 120_000;
/// 切 /tree 过滤标签后等选择器重画的上限；本地重画，不需要等模型。
const TREE_FILTER_TIMEOUT_MS: u64 = 2_000;
const SUMMARY_NO: &str = "0";
const TREE_ACT_LABEL: &str = "label";
const TREE_ACT_LABEL_SAVE: &str = "label-save";

/// 取走 omp 输入框里的草稿（文字 + 挂着的图片）并清空它；本来就空返回 None。
fn take_editor_text(session: &Arc<TspSession>) -> Result<Option<Value>, String> {
    let Some(editor) = session.probe(find_composer_editor_any)? else {
        return Ok(None);
    };
    if editor.text.is_empty() {
        return Ok(None);
    }
    let text = editor.text.clone();
    let draft = session.probe(move |doc| crate::tsp::image_paste::editor_draft(doc, &text))?;
    session.send_event(super::composer::clear_editor_event(&editor));
    session.wait_for(
        |doc| {
            find_composer_editor_any(doc)
                .is_none_or(|editor| editor.text.is_empty())
                .then_some(())
        },
        Duration::from_millis(CONFIRM_TIMEOUT_MS),
        "omp's input box did not clear",
    )?;
    Ok(Some(draft))
}

/// omp 的 `/tree` 默认 `treeFilterMode=branches`：分叉过的会话开成 Branches 图，目标旧消息不在 `items` 里。
/// 先切到 All（或按一次 filter）让条目列表出来；目标本来就在时什么都不发。
fn show_tree_entry(session: &Arc<TspSession>, picker: TreePicker, entry_id: &str) -> TreePicker {
    if picker.items.iter().any(|item| item == entry_id) {
        return picker;
    }
    let mut actions: Vec<(String, Option<String>)> = Vec::new();
    if picker.tabs.iter().any(|tab| tab == "all") {
        actions.push(("tab".into(), Some("all".into())));
    }
    if picker.actions.iter().any(|action| action == "filter") {
        actions.push(("filter".into(), None));
    }
    for (act, value) in actions {
        let mut event = json!({ "ev": "action", "sf": picker.sf, "id": picker.id, "act": act });
        if let Some(value) = value {
            event["value"] = Value::String(value);
        }
        session.send_event(event);
        let wanted = entry_id.to_string();
        let found = session.wait_for(
            move |doc| {
                find_tree_picker(doc)
                    .filter(|picker| picker.items.iter().any(|item| item == &wanted))
            },
            Duration::from_millis(TREE_FILTER_TIMEOUT_MS),
            "omp's session tree did not show that entry",
        );
        if let Ok(picker) = found {
            return picker;
        }
    }
    picker
}

impl TspCommands {
    /// 驱动 omp 的 `/tree`：把叶子移到 `entry_id`（同一个会话文件，不新建任务）；summarize = Shift+Enter。
    pub fn rewind_to(&self, entry_id: &str, summarize: bool) -> Result<(), String> {
        self.host.start()?;
        if self.host.working() {
            return Err("the session is busy; wait for the current turn to finish".into());
        }
        let (sf, composer_id) = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let _ = take_editor_text(&session)?;
        session.send_event(json!({ "ev": "send", "sf": sf, "id": composer_id, "text": "/tree" }));
        let picker = session.wait_for(
            find_tree_picker,
            Duration::from_millis(PICKER_TIMEOUT_MS),
            "omp's session tree did not open in time",
        )?;
        let picker = show_tree_entry(&session, picker, entry_id);
        if !picker.items.iter().any(|item| item == entry_id)
            || (summarize && !picker.actions.iter().any(|action| action == "summarize"))
        {
            session.send_keys(ESC_KEY.to_string());
            return Err("omp's session tree does not offer that".into());
        }
        let replies_before = session.probe(reply_mark)?;
        if summarize {
            session.send_event(
                json!({ "ev": "select", "sf": picker.sf, "id": picker.id, "item": entry_id }),
            );
            session.send_event(
                json!({ "ev": "action", "sf": picker.sf, "id": picker.id, "act": "summarize" }),
            );
            if let Err(error) = session.wait_for(
                |doc| {
                    (find_tree_picker(doc).is_none() && find_summary_picker(doc).is_none())
                        .then_some(())
                },
                Duration::from_millis(SUMMARY_TIMEOUT_MS),
                "omp did not finish summarizing the abandoned branch",
            ) {
                session.send_keys(ESC_KEY.to_string());
                return Err(error);
            }
        } else {
            session.send_event(
                json!({ "ev": "activate", "sf": picker.sf, "id": picker.id, "item": entry_id }),
            );
            let outcome = session.wait_for(
                |doc| {
                    if find_summary_picker(doc).is_some() {
                        Some("prompt")
                    } else if find_tree_picker(doc).is_none() {
                        Some("closed")
                    } else {
                        None
                    }
                },
                Duration::from_millis(CONFIRM_TIMEOUT_MS),
                "omp did not move to that message",
            );
            match outcome {
                Err(error) => {
                    session.send_keys(ESC_KEY.to_string());
                    return Err(error);
                }
                Ok("prompt") => {
                    // omp 开着 branchSummary.enabled 时会问要不要摘要：不摘要才和 studio 的回溯一致。
                    if let Ok(Some((prompt_sf, prompt_id))) = session.probe(find_summary_picker) {
                        session.send_event(json!({
                            "ev": "activate", "sf": prompt_sf, "id": prompt_id, "item": SUMMARY_NO,
                        }));
                        session.wait_for(
                            |doc| find_summary_picker(doc).is_none().then_some(()),
                            Duration::from_millis(CONFIRM_TIMEOUT_MS),
                            "omp did not leave its summary prompt",
                        )?;
                    }
                }
                Ok(_) => {}
            }
        }
        // 选择器关了；输入框的预填（或回话）可能晚一帧到。等不到不算失败：文字取自会话文件。
        if let Err(error) = session.wait_for(
            move |doc| {
                (has_navigated(doc, &replies_before)
                    || find_composer_editor_any(doc).is_some_and(|editor| !editor.text.is_empty()))
                .then_some(())
            },
            Duration::from_millis(NAVIGATION_SETTLE_MS),
            "omp did not report the navigation",
        ) {
            let same_session = self
                .host
                .session()
                .is_some_and(|current| Arc::ptr_eq(&current, &session));
            if !same_session {
                return Err(error);
            }
        }
        take_editor_text(&session)?;
        Ok(())
    }

    /// 给会话树里的一个条目打标签 / 清掉标签（label 为 None 或空串 = 清除）：经 omp 的 `/tree`
    /// （`select` → `action label` → 填字 → `action label-save`），不读改写会话文件，避免覆盖 omp 追加的行。
    /// 标签不动叶子，也不动对话。要求这一轮已结束。
    pub fn label_entry(
        &self,
        session_file: Option<&str>,
        entry_id: &str,
        label: Option<&str>,
    ) -> Result<(), String> {
        use crate::features::history::session_tree::{is_labellable_entry, read_session_entries};
        let entries = match session_file {
            Some(file) => read_session_entries(std::path::Path::new(file))?,
            None => Vec::new(),
        };
        if !is_labellable_entry(&entries, entry_id) {
            return Err("that entry cannot be labelled".into());
        }
        let text = label.map(str::trim).unwrap_or_default().to_string();
        self.host.start()?;
        if self.host.working() {
            return Err("the session is busy; wait for the current turn to finish".into());
        }
        let (sf, composer_id) = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let _ = take_editor_text(&session)?;
        session.send_event(json!({ "ev": "send", "sf": sf, "id": composer_id, "text": "/tree" }));
        let picker = session.wait_for(
            find_tree_picker,
            Duration::from_millis(PICKER_TIMEOUT_MS),
            "omp's session tree did not open in time",
        )?;
        let picker = show_tree_entry(&session, picker, entry_id);
        if !picker.items.iter().any(|item| item == entry_id)
            || !picker.actions.iter().any(|action| action == TREE_ACT_LABEL)
        {
            session.send_keys(ESC_KEY.to_string());
            return Err("omp's session tree does not offer that".into());
        }
        let result = (|| -> Result<(), String> {
            session.send_event(
                json!({ "ev": "select", "sf": picker.sf, "id": picker.id, "item": entry_id }),
            );
            session.send_event(
                json!({ "ev": "action", "sf": picker.sf, "id": picker.id, "act": TREE_ACT_LABEL }),
            );
            let input = session.wait_for(
                find_tree_label_input,
                Duration::from_millis(CONFIRM_TIMEOUT_MS),
                "omp did not open its label box",
            )?;
            if input.text != text {
                let len = input.text.encode_utf16().count();
                let cursor = text.encode_utf16().count();
                let wanted = text.clone();
                session.send_event(json!({
                    "ev": "edit",
                    "sf": input.sf,
                    "id": input.id,
                    "from": 0,
                    "to": len,
                    "text": text,
                    "cursor": cursor,
                    "len": len,
                }));
                session.wait_for(
                    move |doc| find_tree_label_input(doc).filter(|input| input.text == wanted),
                    Duration::from_millis(CONFIRM_TIMEOUT_MS),
                    "omp's label box did not take the text",
                )?;
            }
            session.send_event(json!({
                "ev": "action", "sf": input.sf, "id": input.picker_id, "act": TREE_ACT_LABEL_SAVE,
            }));
            session.wait_for(
                |doc| find_tree_label_input(doc).is_none().then_some(()),
                Duration::from_millis(CONFIRM_TIMEOUT_MS),
                "omp did not save the label",
            )
        })();
        // 不管成败都把选择器关掉：它是 modal，开着会挡住别的操作。
        session.send_keys(ESC_KEY.to_string());
        result?;
        session.wait_for(
            |doc| find_tree_picker(doc).is_none().then_some(()),
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not close its session tree",
        )?;
        Ok(())
    }

    /// 模式命令（`/plan` `/plan-review` `/vibe` `/loop`）：它们是切换，发之前看当前模式，发出后等模式变成预期
    /// 的样子或 omp 弹出确认 / 评审弹窗。没生效而 omp 给了状态 toast = 被拒，原文抛出。
    pub fn run_mode_command(
        &self,
        op: crate::tsp::facts::ModeOp,
        text: &str,
    ) -> Result<String, String> {
        self.host.start()?;
        let target = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let before = session.probe(crate::tsp::facts::composer_facts)?.mode;
        if let Some(blocker) = crate::tsp::facts::mode_command_blocker(op, before.as_ref()) {
            return Err(blocker.into());
        }
        let replies_before = session.probe(reply_mark)?;
        session.send_event(json!({ "ev": "send", "sf": target.0, "id": target.1, "text": text }));
        let before_check = before.clone();
        let check = move |document: &TspDocument| -> Option<Result<Option<String>, String>> {
            let toast = fresh_replies(document, &replies_before)
                .into_iter()
                .next()
                .map(|reply| reply.text);
            let facts = crate::tsp::facts::composer_facts(document);
            let now = if facts.composer {
                facts.mode
            } else {
                before_check.clone()
            };
            let modal = crate::tsp::task_status::derive_task_status(document)
                .modal
                .is_some();
            if crate::tsp::facts::mode_command_done(op, before_check.as_ref(), now.as_ref(), modal)
            {
                return Some(Ok(toast));
            }
            toast.map(Err)
        };
        match session.wait_for(
            check,
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            &format!("omp did not confirm {text}"),
        )? {
            Ok(toast) => Ok(toast.unwrap_or_default()),
            Err(error) => Err(error),
        }
    }
}

impl TspCommands {
    fn open_hub(
        &self,
        session: &Arc<TspSession>,
        sf: &str,
        composer_id: &str,
    ) -> Result<crate::tsp::agent_hub::HubPicker, String> {
        if let Ok(Some(picker)) = session.probe(crate::tsp::agent_hub::find_hub_picker) {
            return Ok(picker);
        }
        if let Ok(Some(opener)) = session.probe(crate::tsp::agent_hub::find_hub_opener) {
            session.send_event(
                json!({ "ev": "action", "sf": opener.sf, "id": opener.id, "act": opener.act }),
            );
        } else {
            session.send_event(json!({ "ev": "send", "sf": sf, "id": composer_id, "text": crate::tsp::agent_hub::HUB_SLASH }));
        }
        let mut picker = session.wait_for(
            crate::tsp::agent_hub::find_hub_picker,
            Duration::from_millis(PICKER_TIMEOUT_MS),
            "omp did not open the Agent Hub",
        )?;
        if picker.items.is_empty() {
            let target = crate::tsp::agent_hub::hub_tab_target(&picker);
            session.send_event(json!({ "ev": "action", "sf": target.sf, "id": target.id, "act": target.act, "value": crate::tsp::agent_hub::HUB_TAB_AGENTS }));
            picker = session.wait_for(
                crate::tsp::agent_hub::find_hub_picker,
                Duration::from_millis(PICKER_TIMEOUT_MS),
                "omp did not show the agents tab",
            )?;
        }
        Ok(picker)
    }

    fn exit_focus(&self, session: &Arc<TspSession>) -> Result<(), String> {
        if let Ok(Some(focus)) = session.probe(crate::tsp::agent_hub::find_focus) {
            if let Some(exit) = focus.exit {
                session.send_event(
                    json!({ "ev": "action", "sf": exit.sf, "id": exit.id, "act": exit.act }),
                );
                let _ = session.wait_for(
                    |doc| {
                        crate::tsp::agent_hub::find_focus(doc)
                            .is_none()
                            .then_some(())
                    },
                    Duration::from_millis(CONFIRM_TIMEOUT_MS),
                    "omp did not leave the subagent focus",
                );
            }
        }
        Ok(())
    }

    pub fn focus_subagent(&self, name: &str) -> Result<(), String> {
        self.host.start()?;
        let (sf, composer_id) = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        if session
            .probe(crate::tsp::agent_hub::find_focus)?
            .is_some_and(|focus| crate::tsp::agent_hub::focus_is(&focus, name))
        {
            return Ok(());
        }
        self.exit_focus(&session)?;
        let picker = self.open_hub(&session, &sf, &composer_id)?;
        if !picker.items.iter().any(|item| item == name) {
            return Err(format!("subagent {name} is not in the Agent Hub"));
        }
        session.send_event(
            json!({ "ev": "activate", "sf": picker.sf, "id": picker.id, "item": name }),
        );
        let wanted = name.to_string();
        session.wait_for(
            move |doc| {
                crate::tsp::agent_hub::find_focus(doc)
                    .filter(|focus| crate::tsp::agent_hub::focus_is(focus, &wanted))
            },
            Duration::from_millis(PICKER_TIMEOUT_MS),
            "omp did not focus that subagent",
        )?;
        Ok(())
    }

    pub fn steer_subagent(&self, name: &str, text: &str) -> Result<(), String> {
        self.focus_subagent(name)?;
        let (sf, composer_id) = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let (users_before, queued_before) = session.probe(|doc| {
            (
                user_message_count(doc),
                super::queue::queue_items(doc).len(),
            )
        })?;
        session.send_event(json!({ "ev": "send", "sf": sf, "id": composer_id, "text": text }));
        // 之前这里只等了一个立刻返回的假条件就退出聚焦；omp 还没来得及处理 send 时会被 Esc 带走。
        // 等文档里真的出现新的用户消息或排队条目，才算这条插话已经交付。
        let accepted = session.wait_for(
            move |doc| message_delivery_observed(doc, users_before, queued_before).then_some(()),
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not accept the message for the subagent",
        );
        let exit = self.exit_focus(&session);
        accepted?;
        exit?;
        Ok(())
    }

    fn hub_action(&self, name: &str, action: &str, done: fn(&str) -> bool) -> Result<(), String> {
        self.host.start()?;
        let (sf, composer_id) = self.host.await_composer()?;
        let session = self
            .host
            .session()
            .ok_or_else(|| "the omp process exited".to_string())?;
        let picker = self.open_hub(&session, &sf, &composer_id)?;
        if !picker.items.iter().any(|item| item == name) {
            return Err(format!("subagent {name} is not in the Agent Hub"));
        }
        session
            .send_event(json!({ "ev": "select", "sf": picker.sf, "id": picker.id, "item": name }));
        session
            .send_event(json!({ "ev": "action", "sf": picker.sf, "id": picker.id, "act": action }));
        let wanted = name.to_string();
        session.wait_for(
            move |doc| crate::tsp::agent_hub::hub_item_dot(doc, &wanted).filter(|dot| done(dot)),
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not apply the Agent Hub action",
        )?;
        session.send_keys(ESC_KEY.to_string());
        let _ = session.wait_for(
            |doc| {
                crate::tsp::agent_hub::find_hub_picker(doc)
                    .is_none()
                    .then_some(())
            },
            Duration::from_millis(CONFIRM_TIMEOUT_MS),
            "omp did not close the Agent Hub",
        );
        Ok(())
    }

    pub fn kill_subagent(&self, name: &str) -> Result<(), String> {
        self.hub_action(name, crate::tsp::agent_hub::HUB_ACTION_KILL, |dot| {
            dot == "error"
        })
    }

    pub fn revive_subagent(&self, name: &str) -> Result<(), String> {
        self.hub_action(name, crate::tsp::agent_hub::HUB_ACTION_REVIVE, |dot| {
            dot != "error"
        })
    }
}

fn file_missing(file: &str) -> bool {
    match std::fs::metadata(file) {
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.kind() == std::io::ErrorKind::NotADirectory =>
        {
            true
        }
        _ => false,
    }
}
