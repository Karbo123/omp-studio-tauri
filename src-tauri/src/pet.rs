// 桌面宠物（docs/architecture/pet.md）：透明、无边框、置顶、不进任务栏的独立窗口（label "pet"）。
// 页面是 src/renderer/pet.html（第二个 HTML 入口），经 src/bridge/pet.ts 暴露的 window.pet 调这里的 pet_invoke；
// 数据存 userData/pet.json（种子、物种、路线、魂、成长、位置、花费），和 Electron 版同一个文件、同样字段。
//
// 和 Electron 版的差别：
// - Tauri 的 set_ignore_cursor_events 没有 forward：窗口让鼠标穿透时页面收不到 mousemove，所以这里用光标轮询
//   判断指针是否进了宠物框，进框时把窗口变回可交互；页面自己的 data-pet-hit 判定仍然管浮层（气泡、属性卡）。
// - 没有 SetWinEventHook 把宠物提回置顶窗口最上层（那需要 Win32 消息钩子），置顶窗口之间的先后按系统默认。
// - 宠物窗口的 IPC 只有一个 pet_invoke 命令 + pet:event:* 事件，主窗口的 petAction / renamePet / getPetSpend
//   在 dispatch() 里实现，接线在 commands/mod.rs（这个模块不碰调度器）。
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::{
    AppHandle, Emitter, Listener, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

use crate::settings::write_json_atomic;
use crate::state::AppState;

/// 窗口大小（DIP，和 pet.css 的 --pet-w / --pet-h 一致）；宠物画在窗口底部正中，上面留给气泡和属性卡。
const WINDOW_W: f64 = 260.0;
const WINDOW_H: f64 = 470.0;
const SPRITE_W: f64 = 180.0;
const SPRITE_H: f64 = 186.0;
/// 宠物在窗口里的默认位置（底部正中）；pet.json 存的是按这个摆时窗口的左上角。
const HOME_X: f64 = (WINDOW_W - SPRITE_W) / 2.0;
const HOME_Y: f64 = WINDOW_H - SPRITE_H;

const SPECIES: [&str; 18] = [
    "pi", "duck", "cat", "owl", "ghost", "robot", "axolotl", "fox", "sprout", "moth", "penguin",
    "hamster", "turtle", "mushroom", "capybara", "drake", "ember", "mecha",
];
/// 物种表扩充前孵出来的宠物：pet.json 里没有 species 时按这张老名单重抽。
const FIRST_SPECIES: usize = 7;
const RARITIES: [&str; 5] = ["common", "uncommon", "rare", "epic", "legendary"];
const RARITY_WEIGHT: [u32; 5] = [60, 25, 10, 4, 1];
const RARITY_FLOOR: [i64; 5] = [5, 15, 25, 35, 50];
const HATS: [&str; 8] = [
    "none",
    "crown",
    "tophat",
    "propeller",
    "halo",
    "wizard",
    "beanie",
    "tinyduck",
];
/// 帽子至少要的稀有度下标（hats[1..] 对应 HATS[1..]）。
const HAT_MIN_RARITY: [usize; 7] = [1, 1, 1, 2, 2, 3, 4];
const STAT_NAMES: [&str; 5] = ["debugging", "patience", "chaos", "wisdom", "snark"];
const BRANCHED_STAGES: [&str; 3] = ["adult", "final", "awakened"];
const MAX_LEVEL: i64 = 99;
const PET_NAME_MAX_CHARS: usize = 24;
const PET_PERSONALITY_MAX_CHARS: usize = 400;
const ACHIEVED_KEEP: usize = 200;
/// 拖动时跟光标的间隔（和 Electron 版一样每 10ms 挪一次窗口）。
const DRAG_FRAME_MS: u64 = 10;
/// 光标轮询间隔：判断指针是否在宠物上（Tauri 没有 forward 的 mousemove）。
const CURSOR_POLL_MS: u64 = 100;
/// 眼睛跟光标：多久看一次（只在朝向变了时发给页面）。
const GAZE_MS: u64 = 200;
/// 跑完一轮后"开心"的样子保持多久。
const DONE_MS: i64 = 4000;
/// 这么久没有任务动静、也没人摸，空闲的宠物就睡着。
const SLEEP_MS: i64 = 10 * 60_000;
/// 被摸时至少隔多久才再说一句（之间只冒爱心）。升级、进化不受限。
const PET_TALK_GAP_MS: i64 = 20_000;
/// 一次性 omp 调用（孵化、说话）的超时。
const VOICE_TIMEOUT_MS: u64 = 60_000;
/// 气泡里一句话最长多少字符（UTF-16 码元，超出截断）。
const PET_LINE_MAX_CHARS: usize = 120;
/// `omp -p --mode json` 的输出给整份请求信息，比纯文字大得多。
const VOICE_OUTPUT_MAX_BYTES: usize = 4 * 1024 * 1024;

// ── 骨：种子确定性地抽出来 ────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub debugging: i64,
    pub patience: i64,
    pub chaos: i64,
    pub wisdom: i64,
    pub snark: i64,
}

impl Stats {
    fn get(self, index: usize) -> i64 {
        match index {
            0 => self.debugging,
            1 => self.patience,
            2 => self.chaos,
            3 => self.wisdom,
            _ => self.snark,
        }
    }

    fn add(&mut self, index: usize, value: i64) {
        match index {
            0 => self.debugging += value,
            1 => self.patience += value,
            2 => self.chaos += value,
            3 => self.wisdom += value,
            _ => self.snark += value,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bones {
    pub species: String,
    pub rarity: String,
    pub hat: String,
    pub shiny: bool,
    pub stats: Stats,
}

/// FNV-1a（32 位），和 shared/pet/bones.ts 的 fnv1a 一样按 UTF-16 码元算。
fn fnv1a(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= unit as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Mulberry32：32 位种子的伪随机数，返回 [0, 1)。
struct Rng(u32);

impl Rng {
    fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut value = self.0;
        value = (value ^ (value >> 15)).wrapping_mul(value | 1);
        value ^= value.wrapping_add((value ^ (value >> 7)).wrapping_mul(value | 61));
        ((value ^ (value >> 14)) as f64) / 4_294_967_296.0
    }

    fn pick(&mut self, len: usize) -> usize {
        ((self.next_f64() * len as f64).floor() as usize).min(len.saturating_sub(1))
    }

    fn int(&mut self, min: i64, max: i64) -> i64 {
        min + (self.next_f64() * (max - min + 1) as f64).floor() as i64
    }
}

fn weighted<T: Copy>(rng: &mut Rng, items: &[T], weight: impl Fn(T) -> u32) -> T {
    let total: u32 = items.iter().map(|item| weight(*item)).sum();
    let mut roll = rng.next_f64() * total as f64;
    for item in items {
        roll -= weight(*item) as f64;
        if roll < 0.0 {
            return *item;
        }
    }
    *items.last().expect("weighted 的候选不能为空")
}

fn roll_hat(rng: &mut Rng, rarity: &str) -> String {
    if rarity == RARITIES[0] {
        return HATS[0].to_string();
    }
    let rarity_index = RARITIES
        .iter()
        .position(|name| *name == rarity)
        .unwrap_or(0);
    let allowed: Vec<&str> = HATS[1..]
        .iter()
        .enumerate()
        .filter(|(index, _)| HAT_MIN_RARITY[*index] <= rarity_index)
        .map(|(_, hat)| *hat)
        .collect();
    allowed[rng.pick(allowed.len())].to_string()
}

fn roll_stats(rng: &mut Rng, rarity: &str) -> Stats {
    let rarity_index = RARITIES
        .iter()
        .position(|name| *name == rarity)
        .unwrap_or(0);
    let floor = RARITY_FLOOR[rarity_index];
    let peak = rng.pick(STAT_NAMES.len());
    let mut dump = rng.pick(STAT_NAMES.len() - 1);
    if dump >= peak {
        dump += 1;
    }
    let mut stats = Stats::default();
    for index in 0..STAT_NAMES.len() {
        let value = if index == peak {
            (floor + 50 + rng.int(0, 30)).min(100)
        } else if index == dump {
            (floor - 4 + rng.int(0, 8)).max(1)
        } else {
            (floor + rng.int(0, 40)).min(100)
        };
        stats.add(index, value);
    }
    stats
}

/// 和 shared/pet/bones.ts 的 rollBones 一致：稀有度 → 物种 →（空抽一次）→ 帽子 → 闪光 → 属性。
fn roll_bones(seed: &str, pool: &[&str]) -> Bones {
    let mut rng = Rng(fnv1a(&format!("omp-studio-pet-2026:{seed}")));
    let rarity = weighted(&mut rng, &RARITIES, |name| {
        RARITY_WEIGHT[RARITIES.iter().position(|item| *item == name).unwrap_or(0)]
    });
    let species = weighted(&mut rng, pool, |name| if name == "pi" { 1 } else { 3 });
    // 这一抽原来抽眼睛样式（眼睛已经画进像素画）：照抽不用，老种子的帽子、闪光、属性才不变。
    rng.next_f64();
    let hat = roll_hat(&mut rng, rarity);
    let shiny = rng.next_f64() < 0.01;
    let stats = roll_stats(&mut rng, rarity);
    Bones {
        species: species.to_string(),
        rarity: rarity.to_string(),
        hat,
        shiny,
        stats,
    }
}

fn bones_of(record: &PetRecord) -> Bones {
    let mut bones = roll_bones(&record.seed, &SPECIES);
    bones.species = record.species.clone();
    bones
}

// ── 成长：经验、等级、阶段、路线 ────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub turn: i64,
    pub gate: i64,
    pub recovered: i64,
    pub error: i64,
    pub pet: i64,
    pub daily: i64,
    pub output: i64,
    pub todo_phase: i64,
    pub goal: i64,
    pub pr: i64,
}

/// 每种按次数算的事件；规则见 `src/shared/pet/growth.ts`（经验、每天上限、给哪项属性 +1、每几次给）。
/// output 按 token 算（见 `apply_output`），不走这里。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Turn,
    Gate,
    Recovered,
    Error,
    Pet,
    Daily,
    TodoPhase,
    Goal,
    Pr,
}

impl Source {
    /// （经验、每天上限、每几次给哪项属性 +1、给属性的间隔）
    fn rule(self) -> (i64, i64, Option<usize>, i64) {
        match self {
            Source::Turn => (0, 30, Some(3), 10),
            Source::Gate => (12, 20, Some(1), 3),
            Source::Recovered => (59, 4, Some(0), 1),
            Source::Error => (0, 3, Some(2), 1),
            Source::Pet => (2, 10, Some(4), 5),
            Source::Daily => (0, 1, None, 1),
            Source::TodoPhase => (70, 10, Some(1), 2),
            Source::Goal => (282, 3, Some(3), 1),
            Source::Pr => (235, 5, Some(0), 1),
        }
    }
}

impl Counts {
    fn get(self, source: Source) -> i64 {
        match source {
            Source::Turn => self.turn,
            Source::Gate => self.gate,
            Source::Recovered => self.recovered,
            Source::Error => self.error,
            Source::Pet => self.pet,
            Source::Daily => self.daily,
            Source::TodoPhase => self.todo_phase,
            Source::Goal => self.goal,
            Source::Pr => self.pr,
        }
    }

    fn add(&mut self, source: Source, value: i64) {
        match source {
            Source::Turn => self.turn += value,
            Source::Gate => self.gate += value,
            Source::Recovered => self.recovered += value,
            Source::Error => self.error += value,
            Source::Pet => self.pet += value,
            Source::Daily => self.daily += value,
            Source::TodoPhase => self.todo_phase += value,
            Source::Goal => self.goal += value,
            Source::Pr => self.pr += value,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Growth {
    pub xp: i64,
    pub totals: Counts,
    pub day: Option<String>,
    pub today: Counts,
    pub streak: i64,
    pub stat_growth: Stats,
    pub achieved: Vec<String>,
}

pub fn empty_growth() -> Growth {
    Growth {
        xp: 0,
        totals: Counts::default(),
        day: None,
        today: Counts::default(),
        streak: 0,
        stat_growth: Stats::default(),
        achieved: Vec::new(),
    }
}

/// 到 level 级累计要多少经验：20 × (level − 1)²。
fn xp_for_level(level: i64) -> i64 {
    20 * (level - 1).pow(2)
}

fn level_of(xp: i64) -> i64 {
    (((xp as f64 / 20.0).sqrt().floor() as i64) + 1).clamp(1, MAX_LEVEL)
}

fn stage_of(level: i64) -> &'static str {
    let stages = [
        ("egg", 1),
        ("baby", 5),
        ("child", 12),
        ("teen", 25),
        ("adult", 45),
        ("final", 70),
        ("awakened", 85),
    ];
    let mut stage = "egg";
    for (candidate, from) in stages {
        if level >= from {
            stage = candidate;
        }
    }
    stage
}

fn branch_of(stats: Stats) -> &'static str {
    let mischief = stats.chaos.max(stats.snark);
    if mischief > stats.debugging.max(stats.patience).max(stats.wisdom) {
        "mischief"
    } else {
        "steady"
    }
}

fn current_stats(bones: &Bones, growth: &Growth) -> Stats {
    let mut stats = bones.stats;
    for index in 0..STAT_NAMES.len() {
        let value = bones.stats.get(index) + growth.stat_growth.get(index);
        let clamped = value.clamp(0, 100);
        stats.add(index, clamped - bones.stats.get(index));
    }
    stats
}

/// 连续签到只在昨天或今天还签过时算数（断了的连签存着旧值，下次签到才清）。
fn live_streak(growth: &Growth) -> i64 {
    let today = day_key(0);
    let yesterday = day_key(-1);
    match growth.day.as_deref() {
        Some(day) if day == today || day == yesterday => growth.streak,
        _ => 0,
    }
}

fn day_key(offset_days: i64) -> String {
    (chrono::Local::now() + chrono::Duration::days(offset_days))
        .format("%Y-%m-%d")
        .to_string()
}

fn daily_xp(streak: i64) -> i64 {
    70 + 12 * (streak - 1).min(10).max(0)
}

struct GrowthStep {
    growth: Growth,
    level_up: Option<i64>,
    evolved: Option<&'static str>,
}

/// 在一份拷贝上记事件（不改原对象）：新的一天第一次有事件时先签到。
fn step(previous: &Growth, record: impl FnOnce(&mut Growth) -> i64) -> GrowthStep {
    let mut growth = previous.clone();
    let today = day_key(0);
    let mut gained = 0;
    if growth.day.as_deref() != Some(today.as_str()) {
        growth.streak = if growth.day.as_deref() == Some(day_key(-1).as_str()) {
            growth.streak + 1
        } else {
            1
        };
        growth.day = Some(today);
        growth.today = Counts::default();
        gained += count(&mut growth, Source::Daily);
    }
    gained += record(&mut growth);
    let from_level = level_of(previous.xp);
    growth.xp += gained;
    let to_level = level_of(growth.xp);
    let evolved = if stage_of(to_level) != stage_of(from_level) {
        Some(stage_of(to_level))
    } else {
        None
    };
    GrowthStep {
        growth,
        level_up: (to_level > from_level).then_some(to_level),
        evolved,
    }
}

fn count(growth: &mut Growth, source: Source) -> i64 {
    let (xp, per_day, stat, every) = source.rule();
    if growth.today.get(source) >= per_day {
        return 0;
    }
    growth.today.add(source, 1);
    growth.totals.add(source, 1);
    if let Some(stat) = stat {
        if growth.totals.get(source) % every == 0 {
            growth.stat_growth.add(stat, 1);
        }
    }
    if source == Source::Daily {
        daily_xp(growth.streak)
    } else {
        xp
    }
}

fn apply_event(previous: &Growth, source: Source) -> GrowthStep {
    step(previous, |growth| count(growth, source))
}

/// 输出 token 换经验：按当天累计取对数，94 × log2(1 + 当天输出 ÷ 5 万)。
fn output_xp(tokens: i64) -> i64 {
    (94.0 * (1.0 + tokens.max(0) as f64 / 50_000.0).log2()).floor() as i64
}

/// 记新写出的输出 token：经验 = 当天累计的曲线涨出来的那一截（outputXp）。
fn apply_output(previous: &Growth, tokens: i64) -> GrowthStep {
    step(previous, |growth| {
        let before = output_xp(growth.today.output);
        growth.today.output += tokens;
        growth.totals.output += tokens;
        output_xp(growth.today.output) - before
    })
}

/// 记一个带 key 的成就（待办阶段、PR）：同一个 key 只算一次（跨重启），已经算过返回 None。
fn apply_achievement(previous: &Growth, source: Source, key: &str) -> Option<GrowthStep> {
    if previous.achieved.iter().any(|existing| existing == key) {
        return None;
    }
    Some(step(previous, |growth| {
        growth.achieved.push(key.to_string());
        let excess = growth.achieved.len().saturating_sub(ACHIEVED_KEEP);
        if excess > 0 {
            growth.achieved.drain(0..excess);
        }
        count(growth, source)
    }))
}

// ── pet.json ────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Soul {
    pub name: String,
    pub personality: String,
    pub hatched_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct VoiceSpend {
    pub calls: i64,
    pub tokens: i64,
    pub cost: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spend {
    pub day: Option<String>,
    pub today: VoiceSpend,
    pub total: VoiceSpend,
}

#[derive(Clone, Debug)]
pub struct PetRecord {
    pub seed: String,
    pub species: String,
    pub branch: Option<String>,
    pub soul: Option<Soul>,
    pub growth: Growth,
    pub position: Option<Position>,
    pub spend: Spend,
}

impl PetRecord {
    fn to_json(&self) -> Value {
        json!({
            "seed": self.seed,
            "species": self.species,
            "branch": self.branch,
            "soul": self.soul,
            "growth": self.growth,
            "position": self
                .position
                .map(|position| json!({ "x": position.x.round() as i64, "y": position.y.round() as i64 })),
            "spend": {
                "day": self.spend.day,
                "today": self.spend.today,
                "total": self.spend.total,
            },
        })
    }
}

fn is_uuid(text: &str) -> bool {
    if text.len() != 36 {
        return false;
    }
    text.bytes().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => byte == b'-',
        _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte),
    })
}

fn valid_day(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

fn count_of(value: Option<&Value>) -> i64 {
    value
        .and_then(Value::as_i64)
        .filter(|value| *value >= 0)
        .unwrap_or(0)
}

fn parse_counts(value: Option<&Value>) -> Counts {
    let record = value.and_then(Value::as_object);
    let read = |key: &str| count_of(record.and_then(|record| record.get(key)));
    Counts {
        turn: read("turn"),
        gate: read("gate"),
        recovered: read("recovered"),
        error: read("error"),
        pet: read("pet"),
        daily: read("daily"),
        output: read("output"),
        todo_phase: read("todoPhase"),
        goal: read("goal"),
        pr: read("pr"),
    }
}

fn parse_stats(value: Option<&Value>) -> Stats {
    let record = value.and_then(Value::as_object);
    let read = |key: &str| count_of(record.and_then(|record| record.get(key)));
    Stats {
        debugging: read("debugging"),
        patience: read("patience"),
        chaos: read("chaos"),
        wisdom: read("wisdom"),
        snark: read("snark"),
    }
}

fn parse_growth(value: Option<&Value>) -> Growth {
    let record = value.and_then(Value::as_object);
    let mut growth = empty_growth();
    growth.xp = count_of(record.and_then(|record| record.get("xp")));
    growth.streak = count_of(record.and_then(|record| record.get("streak")));
    growth.day = record
        .and_then(|record| record.get("day"))
        .and_then(Value::as_str)
        .filter(|day| valid_day(day))
        .map(str::to_owned);
    growth.totals = parse_counts(record.and_then(|record| record.get("totals")));
    growth.today = parse_counts(record.and_then(|record| record.get("today")));
    growth.stat_growth = parse_stats(record.and_then(|record| record.get("statGrowth")));
    if let Some(achieved) = record
        .and_then(|record| record.get("achieved"))
        .and_then(Value::as_array)
    {
        growth.achieved = achieved
            .iter()
            .filter_map(Value::as_str)
            .filter(|key| !key.is_empty() && key.encode_utf16().count() <= 500)
            .map(str::to_owned)
            .collect();
        let excess = growth.achieved.len().saturating_sub(ACHIEVED_KEEP);
        if excess > 0 {
            growth.achieved.drain(0..excess);
        }
    }
    growth
}

fn parse_soul(value: Option<&Value>) -> Option<Soul> {
    let record = value?.as_object()?;
    let name = record.get("name")?.as_str()?;
    if name.trim().is_empty() || name.encode_utf16().count() > PET_NAME_MAX_CHARS {
        return None;
    }
    let personality = record.get("personality")?.as_str()?;
    if personality.encode_utf16().count() > PET_PERSONALITY_MAX_CHARS {
        return None;
    }
    let hatched_at = record.get("hatchedAt")?.as_f64()?;
    if !hatched_at.is_finite() {
        return None;
    }
    Some(Soul {
        name: name.to_owned(),
        personality: personality.to_owned(),
        hatched_at: hatched_at as i64,
    })
}

fn parse_position(value: Option<&Value>) -> Option<Position> {
    let record = value?.as_object()?;
    let x = record.get("x")?.as_f64()?;
    let y = record.get("y")?.as_f64()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some(Position {
        x: x.round(),
        y: y.round(),
    })
}

fn parse_voice_spend(value: Option<&Value>) -> VoiceSpend {
    let record = value.and_then(Value::as_object);
    VoiceSpend {
        calls: count_of(record.and_then(|record| record.get("calls"))),
        tokens: count_of(record.and_then(|record| record.get("tokens"))),
        cost: record
            .and_then(|record| record.get("cost"))
            .and_then(Value::as_f64)
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
            .unwrap_or(0.0),
    }
}

fn parse_spend(value: Option<&Value>) -> Spend {
    let record = value.and_then(Value::as_object);
    Spend {
        day: record
            .and_then(|record| record.get("day"))
            .and_then(Value::as_str)
            .filter(|day| valid_day(day))
            .map(str::to_owned),
        today: parse_voice_spend(record.and_then(|record| record.get("today"))),
        total: parse_voice_spend(record.and_then(|record| record.get("total"))),
    }
}

/// 新孵化一只：新种子，物种按现在的物种表抽。
fn newborn() -> PetRecord {
    let seed = uuid::Uuid::new_v4().to_string();
    let species = roll_bones(&seed, &SPECIES).species;
    PetRecord {
        seed,
        species,
        branch: None,
        soul: None,
        growth: empty_growth(),
        position: None,
        spend: Spend::default(),
    }
}

/// 逐字段校验 pet.json；没有文件或种子坏了 = 新孵化一只（位置和花费照留）。
fn parse_record(raw: Option<&Value>) -> PetRecord {
    let record = raw.and_then(Value::as_object);
    let position = parse_position(record.and_then(|record| record.get("position")));
    let spend = parse_spend(record.and_then(|record| record.get("spend")));
    let seed = record
        .and_then(|record| record.get("seed"))
        .and_then(Value::as_str)
        .filter(|seed| is_uuid(seed));
    let Some(seed) = seed else {
        let mut fresh = newborn();
        fresh.position = position;
        fresh.spend = spend;
        return fresh;
    };
    let species = record
        .and_then(|record| record.get("species"))
        .and_then(Value::as_str)
        .filter(|species| SPECIES.contains(species))
        .map(str::to_owned)
        .unwrap_or_else(|| roll_bones(seed, &SPECIES[..FIRST_SPECIES]).species);
    let branch = record
        .and_then(|record| record.get("branch"))
        .and_then(Value::as_str)
        .filter(|branch| *branch == "steady" || *branch == "mischief")
        .map(str::to_owned);
    PetRecord {
        seed: seed.to_owned(),
        species,
        branch,
        soul: parse_soul(record.and_then(|record| record.get("soul"))),
        growth: parse_growth(record.and_then(|record| record.get("growth"))),
        position,
        spend,
    }
}

/// userData/pet.json：只有主进程写，每次改动整份原子写（文件很小，经验也是低频）。
pub struct PetService {
    file: PathBuf,
    record: Mutex<PetRecord>,
    /// 写盘专用锁：按改动的先后串行写，读改写的旧值不会盖掉新值（Electron 版的 #saving 串行链）。
    write_lock: Mutex<()>,
}

impl PetService {
    pub fn load(file: PathBuf) -> Self {
        let raw = crate::settings::read_json_file(&file);
        let record = parse_record(raw.as_ref());
        Self {
            file,
            record: Mutex::new(record),
            write_lock: Mutex::new(()),
        }
    }

    pub fn get(&self) -> PetRecord {
        self.record.lock().clone()
    }

    pub fn update(&self, patch: impl FnOnce(&mut PetRecord)) -> PetRecord {
        let _writing = self.write_lock.lock();
        let next = {
            let mut guard = self.record.lock();
            patch(&mut guard);
            guard.clone()
        };
        self.save(&next);
        next
    }

    /// 等写盘做完（退出时调用；写是同步的，拿一下锁就代表之前的都写完了）。
    pub fn flush(&self) {
        let _pending = self.write_lock.lock();
    }

    fn save(&self, record: &PetRecord) {
        if let Err(error) = write_json_atomic(&self.file, &record.to_json()) {
            log::warn!("保存 pet.json 失败: {error}");
        }
    }

    /// 到了成年还没定路线：按此刻的属性定下来，以后不变（老文件启动时补定）。
    pub fn settle_branch(&self) {
        let record = self.get();
        if record.branch.is_some() {
            return;
        }
        let level = level_of(record.growth.xp);
        if !BRANCHED_STAGES.contains(&stage_of(level)) {
            return;
        }
        let bones = bones_of(&record);
        let branch = branch_of(current_stats(&bones, &record.growth));
        self.update(|record| record.branch = Some(branch.to_string()));
    }
}

// ── 窗口和布局 ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    x: f64,
    y: f64,
    below: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            x: HOME_X,
            y: HOME_Y,
            below: false,
        }
    }
}

impl Layout {
    fn to_json(self) -> Value {
        json!({ "x": self.x, "y": self.y, "below": self.below })
    }
}

/// 按宠物的位置摆窗口，窗口整个留在工作区里：宠物上方放得下浮层时宠物在窗口底边，放不下（贴近屏幕上边）时
/// 宠物在窗口顶边、浮层在下面；左右靠屏幕边时窗口夹在屏幕里，宠物偏到窗口一侧。
fn arrange(position: Position, area: Rect) -> (Position, Layout) {
    let sprite_x = position.x + HOME_X;
    let sprite_y = position.y + HOME_Y;
    let below = sprite_y - area.y < HOME_Y;
    let x = position.x.max(area.x).min(area.x + area.w - WINDOW_W);
    let y = if below { sprite_y } else { position.y };
    (
        Position { x, y },
        Layout {
            x: sprite_x - x,
            y: sprite_y - y,
            below,
        },
    )
}

/// 把存盘的位置夹到工作区里：保证宠物本身整个看得见；没摆过（None）时放在主屏工作区右下角（留 24px）。
fn clamp_position(position: Option<Position>, area: Rect) -> Position {
    let Some(position) = position else {
        return Position {
            x: area.x + area.w - WINDOW_W - 24.0,
            y: area.y + area.h - WINDOW_H,
        };
    };
    let sprite_x = (position.x + HOME_X)
        .max(area.x)
        .min(area.x + area.w - SPRITE_W);
    let sprite_y = (position.y + HOME_Y)
        .max(area.y)
        .min(area.y + area.h - SPRITE_H);
    Position {
        x: (sprite_x - HOME_X).round(),
        y: (sprite_y - HOME_Y).round(),
    }
}

fn rect_from_monitor(monitor: &tauri::Monitor) -> Rect {
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    Rect {
        x: area.position.x as f64 / scale,
        y: area.position.y as f64 / scale,
        w: area.size.width as f64 / scale,
        h: area.size.height as f64 / scale,
    }
}

fn primary_area(app: &AppHandle) -> Rect {
    app.primary_monitor()
        .ok()
        .flatten()
        .as_ref()
        .map(rect_from_monitor)
        .unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        })
}

fn overlap_area(first: Rect, second: Rect) -> f64 {
    let width = (first.x + first.w).min(second.x + second.w) - first.x.max(second.x);
    let height = (first.y + first.h).min(second.y + second.h) - first.y.max(second.y);
    if width <= 0.0 || height <= 0.0 {
        0.0
    } else {
        width * height
    }
}

/// 宠物（窗口底部正中摆时）所在显示器的工作区（DIP）和那块屏的缩放比例；同 Electron 的 getDisplayMatching：
/// 取与宠物矩形相交面积最大的显示器。
fn area_for(app: &AppHandle, position: Position) -> (Rect, f64) {
    let sprite = Rect {
        x: position.x + HOME_X,
        y: position.y + HOME_Y,
        w: SPRITE_W,
        h: SPRITE_H,
    };
    let mut best: Option<(tauri::Monitor, f64)> = None;
    for monitor in app.available_monitors().unwrap_or_default() {
        let overlap = overlap_area(rect_from_monitor(&monitor), sprite);
        if overlap > 0.0
            && best
                .as_ref()
                .map(|(_, area)| overlap > *area)
                .unwrap_or(true)
        {
            best = Some((monitor, overlap));
        }
    }
    if let Some((monitor, _)) = best {
        return (rect_from_monitor(&monitor), monitor.scale_factor());
    }
    match app.primary_monitor().ok().flatten() {
        Some(monitor) => (rect_from_monitor(&monitor), monitor.scale_factor()),
        None => (
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
            1.0,
        ),
    }
}

fn position_of(window: &WebviewWindow, layout: Layout) -> Position {
    let scale = window.scale_factor().unwrap_or(1.0);
    let origin = window
        .outer_position()
        .unwrap_or(PhysicalPosition::new(0, 0));
    Position {
        x: origin.x as f64 / scale + layout.x - HOME_X,
        y: origin.y as f64 / scale + layout.y - HOME_Y,
    }
}

fn runtime() -> Arc<Runtime> {
    let mut guard = RUNTIME.lock();
    if let Some(runtime) = guard.as_ref() {
        return Arc::clone(runtime);
    }
    let created = Arc::new(Runtime::default());
    *guard = Some(Arc::clone(&created));
    created
}

#[derive(Default)]
struct Runtime {
    dragging: AtomicBool,
    interactive: AtomicBool,
    layout: Mutex<Layout>,
    /// 页面加载完了才收得到 `pet:event:*`；加载前的一次性动作（打开属性卡等）先攒着。
    loaded: AtomicBool,
    pending: Mutex<Vec<Value>>,
    /// 主进程启动过宠物（Electron 版的 store !== null；e2e 可以完全不起）。
    started: AtomicBool,
    /// 每个任务最近一次状态（mood 汇总用）。
    tasks: Mutex<HashMap<String, Value>>,
    tracker: Mutex<PetTaskTracker>,
    /// 刚有任务跑完一轮的"开心"到什么时候（毫秒时间戳）。
    done_until: AtomicI64,
    /// 最近一次有动静（任务状态变化、被摸）的时间。
    last_activity: AtomicI64,
    /// 上一次说话的时间；一次状态变化里只让第一次升级说话。
    last_spoke: Mutex<i64>,
    done_token: AtomicU64,
    /// 睡着的计时：醒来一次加一，专门的睡醒线程重新数。
    sleep_generation: AtomicU64,
    sleep_lock: Mutex<()>,
    sleep_cv: Condvar,
    /// 正在孵化的是哪一代；取消换一代，旧的一次作废。
    hatching: Mutex<Option<u64>>,
    /// 进行中的 omp 调用（孵化、说话）的 pid；重新孵化、关掉宠物、退出时全部取消。
    voices: Mutex<Vec<u32>>,
    voice_generation: AtomicU64,
}

static RUNTIME: Mutex<Option<Arc<Runtime>>> = Mutex::new(None);

fn now_ms() -> i64 {
    chrono::Local::now().timestamp_millis()
}

/// 一次状态变化里认出的成长事件（任务 id 已经折进成就 key）。
#[derive(Clone, Debug, PartialEq)]
enum PetTaskEvent {
    Counted { kind: Source },
    Output { tokens: i64 },
    Achievement { kind: Source, key: String },
}

/// 记住每个任务上一次的状态（shared/pet/mood.ts 的 PetTaskTracker）：
/// running → idle 算跑完一轮（出过错的任务再算 recovered）、needs_you → 其它算门处理掉了、
/// 变成 error 算出错、会话累计输出涨了算 output、待办阶段 / PR 号从无到有算成就。
#[derive(Default)]
struct PetTaskTracker {
    last: HashMap<String, String>,
    failed: HashSet<String>,
    output: HashMap<String, i64>,
    phases: HashMap<String, HashSet<String>>,
    pr: HashMap<String, Option<i64>>,
}

impl PetTaskTracker {
    fn update(&mut self, state: &Value) -> Vec<PetTaskEvent> {
        let mut events = Vec::new();
        let id = state
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        self.track_output(state, &id, &mut events);
        let status = state
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let previous = self.last.get(&id).cloned();
        let working = status == "running" || previous.as_deref() == Some("running");
        let phases = finished_phases(state);
        let known = self.phases.get(&id).cloned().unwrap_or_default();
        if working {
            for key in &phases {
                if !known.contains(key) {
                    events.push(PetTaskEvent::Achievement {
                        kind: Source::TodoPhase,
                        key: format!("todo:{id}:{key}"),
                    });
                }
            }
        }
        self.phases.insert(id.clone(), phases.into_iter().collect());
        let pr = state.get("prNumber").and_then(Value::as_i64);
        if working && pr.is_some() && self.pr.get(&id).copied().flatten() != pr {
            let cwd = state.get("cwd").and_then(Value::as_str).unwrap_or_default();
            events.push(PetTaskEvent::Achievement {
                kind: Source::Pr,
                key: format!("pr:{cwd}#{}", pr.unwrap_or_default()),
            });
        }
        self.pr.insert(id.clone(), pr);
        self.last.insert(id.clone(), status.clone());
        if previous.is_none() || previous.as_deref() == Some(status.as_str()) {
            return events;
        }
        if previous.as_deref() == Some("needs_you") && status != "stopped" && status != "error" {
            events.push(PetTaskEvent::Counted { kind: Source::Gate });
        }
        if previous.as_deref() == Some("running") && status == "idle" {
            events.push(PetTaskEvent::Counted { kind: Source::Turn });
            if self.failed.remove(&id) {
                events.push(PetTaskEvent::Counted {
                    kind: Source::Recovered,
                });
            }
        }
        if status == "error" {
            self.failed.insert(id);
            events.push(PetTaskEvent::Counted {
                kind: Source::Error,
            });
        }
        events
    }

    fn track_output(&mut self, state: &Value, id: &str, events: &mut Vec<PetTaskEvent>) {
        let Some(tokens) = state
            .get("sessionUsage")
            .and_then(|usage| usage.get("tokens"))
        else {
            return;
        };
        let read = |key: &str| tokens.get(key).and_then(Value::as_i64).unwrap_or(0);
        if read("input") + read("output") + read("cacheRead") + read("cacheWrite") == 0 {
            return;
        }
        let output = read("output");
        let seen = self.output.get(id).copied();
        self.output.insert(id.to_string(), output);
        if let Some(seen) = seen {
            if output > seen {
                events.push(PetTaskEvent::Output {
                    tokens: output - seen,
                });
            }
        }
    }

    fn forget(&mut self, id: &str) {
        self.last.remove(id);
        self.failed.remove(id);
        self.output.remove(id);
        self.phases.remove(id);
        self.pr.remove(id);
    }
}

/// 全部条目都完成的待办阶段（放弃的算完成，至少一条真完成）。key = 阶段名 + 条目内容的哈希。
fn finished_phases(state: &Value) -> Vec<String> {
    let Some(phases) = state.get("todoPhases").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut finished = Vec::new();
    for phase in phases {
        let Some(tasks) = phase.get("tasks").and_then(Value::as_array) else {
            continue;
        };
        let some_completed = tasks
            .iter()
            .any(|task| task.get("status").and_then(Value::as_str) == Some("completed"));
        let all_done = tasks.iter().all(|task| {
            matches!(
                task.get("status").and_then(Value::as_str),
                Some("completed") | Some("abandoned")
            )
        });
        if !some_completed || !all_done {
            continue;
        }
        let name = phase
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut joined = name.to_string();
        for task in tasks {
            joined.push('\n');
            joined.push_str(
                task.get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
        }
        finished.push(format!("{:x}", fnv1a(&joined)));
    }
    finished
}

/// 持续状态的优先级：有任务等你 > 有任务出错 > 有任务在跑 > 空闲（done 是主进程叠加的一阵子）。
fn summarize_tasks(tasks: &HashMap<String, Value>) -> &'static str {
    let mut error = false;
    let mut running = false;
    for task in tasks.values() {
        match task
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "needs_you" => return "waiting",
            "error" => error = true,
            "running" | "starting" => running = true,
            _ => {}
        }
    }
    if error {
        "error"
    } else if running {
        "running"
    } else {
        "idle"
    }
}

fn mood() -> &'static str {
    let runtime = runtime();
    let base = summarize_tasks(&runtime.tasks.lock());
    let now = now_ms();
    if (base == "idle" || base == "running") && now < runtime.done_until.load(Ordering::SeqCst) {
        return "done";
    }
    if base == "idle" && now - runtime.last_activity.load(Ordering::SeqCst) >= SLEEP_MS {
        return "sleeping";
    }
    base
}

/// 有动静（任务状态变化、被摸）：醒着，从现在起重新数到睡着。
fn wake() {
    let shared = runtime();
    shared.last_activity.store(now_ms(), Ordering::SeqCst);
    shared.sleep_generation.fetch_add(1, Ordering::SeqCst);
    shared.sleep_cv.notify_one();
}

/// 一个常驻线程负责"DONE 之后这么久没动静就睡着"的推送，免得每次任务状态变化都起一个睡 10 分钟的线程。
fn spawn_sleep_watcher(app: AppHandle) {
    std::thread::spawn(move || {
        let shared = runtime();
        let mut seen = shared.sleep_generation.load(Ordering::SeqCst);
        loop {
            let deadline = Instant::now() + Duration::from_millis(SLEEP_MS as u64 + 50);
            let mut guard = shared.sleep_lock.lock();
            let mut fired = false;
            loop {
                let generation = shared.sleep_generation.load(Ordering::SeqCst);
                if generation != seen {
                    seen = generation;
                    break;
                }
                let now = Instant::now();
                if now >= deadline {
                    fired = true;
                    break;
                }
                let _ = shared.sleep_cv.wait_for(&mut guard, deadline - now);
            }
            drop(guard);
            if fired && shared.sleep_generation.load(Ordering::SeqCst) == seen {
                push_view_app(&app);
            }
        }
    });
}

fn schedule_done_push(app: &AppHandle) {
    let shared = runtime();
    let token = shared.done_token.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(DONE_MS as u64 + 50));
        if runtime().done_token.load(Ordering::SeqCst) == token {
            push_view_app(&app);
        }
    });
}

fn push_view_app(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        push_view(app, &state);
    }
}

/// 记一步成长；升级、进化时冒提示，may_talk 时让它说一句（一次状态变化里只第一次升级说话）。
fn grow(app: &AppHandle, step: GrowthStep, may_talk: bool) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let GrowthStep {
        growth,
        level_up,
        evolved,
    } = step;
    state.pet.update(|record| record.growth = growth);
    state.pet.settle_branch();
    if let Some(stage) = evolved {
        send_reaction(app, json!({ "kind": "evolve", "stage": stage }));
        if may_talk {
            say(app, VoiceTrigger::Evolve(stage), 0, true);
        }
    } else if let Some(level) = level_up {
        send_reaction(app, json!({ "kind": "levelUp", "level": level }));
        if may_talk {
            say(app, VoiceTrigger::LevelUp(level), 0, true);
        }
    }
}

/// 记一次按次数算的事件；返回它算没算进来（超过当天上限的不算）。
fn grow_by(app: &AppHandle, source: Source, may_talk: bool) -> bool {
    let Some(state) = app.try_state::<AppState>() else {
        return false;
    };
    let growth = state.pet.get().growth;
    let before = growth.totals.get(source);
    let step = apply_event(&growth, source);
    let counted = step.growth.totals.get(source) > before;
    grow(app, step, may_talk);
    counted
}

/// 记一件任务事件。成就同一项已经算过、或这类成就今天已到上限的不撒彩纸。
fn on_task_event(app: &AppHandle, event: PetTaskEvent, may_talk: bool) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    match event {
        PetTaskEvent::Output { tokens } => {
            let growth = state.pet.get().growth;
            grow(app, apply_output(&growth, tokens), may_talk);
        }
        PetTaskEvent::Achievement { kind, key } => {
            let growth = state.pet.get().growth;
            let Some(step) = apply_achievement(&growth, kind, &key) else {
                return;
            };
            let counted = step.growth.totals.get(kind) != growth.totals.get(kind);
            grow(app, step, may_talk);
            if counted {
                send_reaction(app, json!({ "kind": "celebrate" }));
            }
        }
        PetTaskEvent::Counted { kind } => {
            if kind == Source::Turn {
                runtime()
                    .done_until
                    .store(now_ms() + DONE_MS, Ordering::SeqCst);
                schedule_done_push(app);
            }
            grow_by(app, kind, may_talk);
        }
    }
}

// ── 魂和说话：一次性 `omp -p` ─────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
enum VoiceTrigger {
    Pet,
    LevelUp(i64),
    Evolve(&'static str),
}

struct VoiceRunner {
    omp: String,
    cwd: PathBuf,
    /// `@tiny`、`@smol` 或 `provider/model`。
    model: String,
    generation: u64,
}

struct VoiceGuard(u32);

impl Drop for VoiceGuard {
    fn drop(&mut self) {
        unregister_voice(self.0);
    }
}

fn voice_generation() -> u64 {
    runtime().voice_generation.load(Ordering::SeqCst)
}

fn register_voice(pid: u32) {
    runtime().voices.lock().push(pid);
}

fn unregister_voice(pid: u32) {
    runtime()
        .voices
        .lock()
        .retain(|candidate| *candidate != pid);
}

/// 取消进行中的 omp 调用：换一代（还没收尾的孵化不再挡住下一次），并结束进程。
fn cancel_voices() {
    let runtime = runtime();
    runtime.voice_generation.fetch_add(1, Ordering::SeqCst);
    let pids: Vec<u32> = runtime.voices.lock().drain(..).collect();
    for pid in pids {
        crate::tsp::session::kill_tree(pid);
    }
}

/// 宠物用哪个模型：配了 tiny 角色就用 `@tiny`，没配退到 smol（角色读不到也交给 omp 解析 `@smol`）。
fn choose_voice_model(roles: Option<&Value>) -> String {
    if roles
        .and_then(|roles| roles.get("tiny"))
        .and_then(Value::as_str)
        .is_some_and(|tiny| !tiny.is_empty())
    {
        "@tiny".to_string()
    } else {
        "@smol".to_string()
    }
}

fn language_name(locale: &str) -> &'static str {
    if locale == "zh-CN" {
        "Simplified Chinese"
    } else {
        "English"
    }
}

fn describe(bones: &Bones, stats: Stats) -> String {
    let stat_line = STAT_NAMES
        .iter()
        .enumerate()
        .map(|(index, name)| format!("{} {}", name.to_uppercase(), stats.get(index)))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "a {} {}{} ({stat_line})",
        bones.rarity,
        if bones.shiny { "shiny " } else { "" },
        bones.species
    )
}

/// `omp -p --mode json` 的输出（一行一个事件）：取 assistant 消息的 `message_end`，文字用最后一条，
/// 用量全部加起来；没有 assistant 消息时 spend 为 None。
fn parse_json_output(stdout: &str) -> (String, Option<VoiceSpend>) {
    let mut text = String::new();
    let mut replies = 0i64;
    let mut tokens = 0i64;
    let mut cost = 0.0f64;
    for line in stdout.lines() {
        if !line.starts_with('{') {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event.get("type").and_then(Value::as_str) != Some("message_end") {
            continue;
        }
        let Some(message) = event.get("message") else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let mut message_text = String::new();
        if let Some(content) = message.get("content").and_then(Value::as_array) {
            for part in content {
                if part.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(piece) = part.get("text").and_then(Value::as_str) {
                        message_text.push_str(piece);
                    }
                }
            }
        }
        text = message_text;
        replies += 1;
        let usage = message.get("usage");
        if let Some(total) = usage
            .and_then(|usage| usage.get("totalTokens"))
            .and_then(Value::as_f64)
        {
            tokens += total as i64;
        }
        if let Some(total) = usage
            .and_then(|usage| usage.get("cost"))
            .and_then(|cost| cost.get("total"))
            .and_then(Value::as_f64)
        {
            cost += total;
        }
    }
    (
        text,
        if replies == 0 {
            None
        } else {
            Some(VoiceSpend {
                calls: 1,
                tokens,
                cost,
            })
        },
    )
}

fn plus_voice(first: VoiceSpend, second: VoiceSpend) -> VoiceSpend {
    VoiceSpend {
        calls: first.calls + second.calls,
        tokens: first.tokens + second.tokens,
        cost: first.cost + second.cost,
    }
}

/// 记一次调用的花费；day 和上次记账不是同一天时 today 从零开始。
fn add_spend(stored: &Spend, spend: VoiceSpend, day: &str) -> Spend {
    let today = if stored.day.as_deref() == Some(day) {
        stored.today
    } else {
        VoiceSpend::default()
    };
    Spend {
        day: Some(day.to_string()),
        today: plus_voice(today, spend),
        total: plus_voice(stored.total, spend),
    }
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn strip_thinking(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    loop {
        let lower = rest.to_lowercase();
        let Some(start) = lower.find("<think") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let Some(close) = lower[start..].find("</think") else {
            break;
        };
        let after_close = start + close;
        let Some(gt) = rest[after_close..].find('>') else {
            break;
        };
        rest = &rest[after_close + gt + 1..];
    }
    out.trim().to_string()
}

/// 模型偶尔不听话：去掉思考块、整段的代码围栏、`<draft>` 标签、成对的引号，首尾空白。
fn clean_output(stdout: &str) -> String {
    let mut text = strip_thinking(&strip_ansi(stdout).replace("\r\n", "\n").trim());
    if text.starts_with("```") {
        if let Some(first) = text.find('\n') {
            let body = &text[first + 1..];
            let trimmed = body.trim_end();
            if let Some(body) = trimmed.strip_suffix("\n```") {
                text = body.trim().to_string();
            }
        }
    }
    let trimmed_end = text.trim_end();
    if text.starts_with("<draft>") && trimmed_end.ends_with("</draft>") {
        let end = trimmed_end.len() - "</draft>".len();
        text = text["<draft>".len()..end].trim().to_string();
    }
    for (open, close) in [("\"", "\""), ("'", "'"), ("“", "”"), ("「", "」")] {
        if text.starts_with(open) && text.ends_with(close) && text.len() >= open.len() + close.len()
        {
            let inner = &text[open.len()..text.len() - close.len()];
            if !inner.contains(open) && !inner.contains(close) {
                text = inner.trim().to_string();
            }
            break;
        }
    }
    text
}

fn truncate_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max_units {
            return &text[..index];
        }
        units += width;
    }
    text
}

fn situation(trigger: VoiceTrigger) -> String {
    match trigger {
        VoiceTrigger::Pet => "The user just petted you.".to_string(),
        VoiceTrigger::LevelUp(level) => format!("You just reached level {level}."),
        VoiceTrigger::Evolve(stage) => format!("You just evolved into your {stage} form."),
    }
}

/// 孵化：按物种和属性起名字、写一句性格。模型输出 JSON；解析不了或超长返回 None（下次打开再试）。
fn hatch_soul(app: &AppHandle, runner: &VoiceRunner, bones: &Bones, locale: &str) -> Option<Soul> {
    let system = [
        "You invent the identity of a tiny pixel-art desktop pet that lives next to a coding app."
            .to_string(),
        format!(
            "The pet is {}. Its highest stat shapes its character; its lowest is its funny weakness.",
            describe(bones, bones.stats)
        ),
        "Reply with JSON only: {\"name\": \"...\", \"personality\": \"...\"}.".to_string(),
        "name: one short cute name (at most 12 characters). personality: one sentence, at most 140 characters."
            .to_string(),
        format!(
            "Write both in {}. No markdown, no code fences.",
            language_name(locale)
        ),
    ]
    .join("\n");
    let text = run_voice(app, runner, &system, "Hatch the pet.")?;
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end < start {
        return None;
    }
    let parsed: Value = serde_json::from_str(&text[start..=end]).ok()?;
    let name = parsed
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let personality = parsed
        .get("personality")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if name.is_empty()
        || name.encode_utf16().count() > PET_NAME_MAX_CHARS
        || personality.encode_utf16().count() > PET_PERSONALITY_MAX_CHARS
    {
        return None;
    }
    Some(Soul {
        name: name.to_string(),
        personality: personality.to_string(),
        hatched_at: now_ms(),
    })
}

/// 一句气泡里的话；失败返回 None。
fn speak_line(
    app: &AppHandle,
    runner: &VoiceRunner,
    bones: &Bones,
    stats: Stats,
    soul: &Soul,
    trigger: VoiceTrigger,
    locale: &str,
) -> Option<String> {
    let system = [
        format!(
            "You are {}, {}: a tiny desktop pet watching the user work with an AI coding agent.",
            soul.name,
            describe(bones, stats)
        ),
        format!("Personality: {}", soul.personality),
        "React to the situation in one short line, in character (high SNARK teases, high PATIENCE soothes, high CHAOS is random).".to_string(),
        format!(
            "At most 60 characters, in {}. Only the line itself: never start with your name or a speaker label. No quotes, no emoji spam, no markdown. Never give coding advice.",
            language_name(locale)
        ),
    ]
    .join("\n");
    let text = run_voice(app, runner, &system, &situation(trigger))?;
    let line = text.lines().next().unwrap_or_default().trim();
    if line.encode_utf16().count() > PET_LINE_MAX_CHARS {
        Some(format!("{}…", truncate_utf16(line, PET_LINE_MAX_CHARS - 1)))
    } else {
        Some(line.to_string())
    }
}

fn voice_runner(state: &AppState) -> Result<VoiceRunner, String> {
    let cwd = crate::features::omp_config::service_cwd(state)?;
    let cwd_text = cwd.to_string_lossy().to_string();
    // 读不到配置不挡：交给 omp 自己解析 @smol（同提示词优化）。
    let roles =
        crate::features::omp_config::model_roles::read_model_roles(state, Some(cwd_text.as_str()))
            .ok();
    let model = choose_voice_model(roles.as_ref());
    let omp = state
        .omp
        .read()
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "omp was not found on PATH".to_string())?;
    Ok(VoiceRunner {
        omp,
        cwd,
        model,
        generation: voice_generation(),
    })
}

fn with_voice<T>(app: &AppHandle, work: impl FnOnce(&VoiceRunner) -> Option<T>) -> Option<T> {
    let state = app.try_state::<AppState>()?;
    match voice_runner(&state) {
        Ok(runner) => work(&runner),
        Err(error) => {
            log::warn!("pet voice unavailable: {error}");
            None
        }
    }
}

/// 跑一次 `omp -p --mode json`；取消 / 超时 / 输出过大都当失败（返回 Err）。
fn run_voice_process(
    runner: &VoiceRunner,
    system: &str,
    input: &str,
) -> Result<(i32, Vec<u8>), String> {
    if voice_generation() != runner.generation {
        return Err("cancelled".into());
    }
    // 未打包的测试可以指向假 omp（宠物语音回放）。
    let (program, prefix) = match crate::omp::test_command_override("STUDIO_TEST_PET_OMP")? {
        Some(over) => (over.command, over.args),
        None => (runner.omp.clone(), Vec::new()),
    };
    let mut args = prefix;
    args.extend([
        "-p".to_string(),
        "--no-session".into(),
        "--tools=".into(),
        "--no-lsp".into(),
        "--no-skills".into(),
        "--no-rules".into(),
        "--no-context-files".into(),
        "--no-title".into(),
        "--model".into(),
        runner.model.clone(),
        "--system-prompt".into(),
        system.to_string(),
        "--mode".into(),
        "json".into(),
    ]);
    crate::startup_gate::spawns_ready();
    let mut command = Command::new(&program);
    command
        .args(&args)
        .current_dir(&runner.cwd)
        // 不等 MCP 服务器（同提示词优化）：1ms 内没就绪的这次不用。
        .env("PI_AUTO_QA", "0")
        .env("OMP_MCP_TIMEOUT_MS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 自己的进程组：看门狗按组收尾，不会连带 studio 自己。
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let pid = child.id();
    // 和别的 omp 子进程一样归 studio 的 Job：主进程被强杀时随它退出。
    let _job = crate::tsp::session::assign_to_own_job(pid);
    register_voice(pid);
    let _guard = VoiceGuard(pid);
    if let Some(mut stdin) = child.stdin.take() {
        let payload = input.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
    }
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let Some(mut stream) = stdout else {
            return;
        };
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if tx.send(chunk[..read].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let stderr = child.stderr.take();
    let stderr_thread = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stream) = stderr {
            let mut chunk = [0u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => text.push_str(&String::from_utf8_lossy(&chunk[..read])),
                }
            }
        }
        text
    });

    let deadline = Instant::now() + Duration::from_millis(VOICE_TIMEOUT_MS);
    let mut raw = Vec::new();
    // 0 = 正常结束，1 = 取消，2 = 超时，3 = 输出过大。
    let mut outcome = 0u8;
    loop {
        if voice_generation() != runner.generation {
            outcome = 1;
            break;
        }
        match rx.recv_timeout(Duration::from_millis(40)) {
            Ok(chunk) => {
                raw.extend_from_slice(&chunk);
                if raw.len() > VOICE_OUTPUT_MAX_BYTES {
                    outcome = 3;
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if Instant::now() >= deadline {
            outcome = 2;
            break;
        }
        if child.try_wait().ok().flatten().is_some() {
            while let Ok(chunk) = rx.try_recv() {
                raw.extend_from_slice(&chunk);
            }
            break;
        }
    }
    if outcome != 0 {
        crate::tsp::session::kill_tree(pid);
        let _ = child.kill();
        let _ = child.wait();
        let _ = stderr_thread.join();
        return Err(match outcome {
            1 => "cancelled".to_string(),
            3 => "output too large".to_string(),
            _ => "timed out".to_string(),
        });
    }
    // stdout 断了之后进程可能还没退：等到超时。
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        if Instant::now() >= deadline {
            crate::tsp::session::kill_tree(pid);
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_thread.join();
            return Err("timed out".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _stderr = stderr_thread.join().unwrap_or_default();
    match status {
        Some(status) => Ok((status.code().unwrap_or(-1), raw)),
        None => Err("omp did not exit".into()),
    }
}

fn run_voice(app: &AppHandle, runner: &VoiceRunner, system: &str, input: &str) -> Option<String> {
    let (code, raw) = match run_voice_process(runner, system, input) {
        Ok(output) => output,
        Err(error) => {
            if error != "cancelled" {
                log::warn!("pet voice: omp did not run: {error}");
            }
            return None;
        }
    };
    let stdout = String::from_utf8_lossy(&raw);
    let (text, spend) = parse_json_output(&stdout);
    // 失败的调用也可能已经花了钱：有用量就记。
    if let Some(spend) = spend {
        if let Some(state) = app.try_state::<AppState>() {
            state.pet.update(|record| {
                record.spend = add_spend(&record.spend, spend, &day_key(0));
            });
        }
    }
    if code != 0 {
        log::warn!("pet voice: omp failed (exit code {code})");
        return None;
    }
    let cleaned = clean_output(&text);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// 还没有魂就孵化一次；失败不重试，等下次打开窗口（启动、重新打开、重新孵化）再试。
fn hatch(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let generation = voice_generation();
    let shared = runtime();
    {
        let hatching = shared.hatching.lock();
        if hatching.as_ref() == Some(&generation) || state.pet.get().soul.is_some() {
            return;
        }
    }
    *shared.hatching.lock() = Some(generation);
    let record = state.pet.get();
    let seed = record.seed.clone();
    let bones = bones_of(&record);
    let locale = state.locale();
    let app = app.clone();
    std::thread::spawn(move || {
        let soul = with_voice(&app, |runner| hatch_soul(&app, runner, &bones, &locale));
        if let Some(soul) = soul {
            let state = app.state::<AppState>();
            let current = state.pet.get();
            // 孵化途中被取消、重新孵化过（种子变了）或已经改了名：这次的魂作废。
            if voice_generation() == generation && current.seed == seed && current.soul.is_none() {
                state.pet.update(|record| record.soul = Some(soul));
                log::info!("pet hatched");
                push_view(&app, &state);
            }
        }
        let runtime = runtime();
        let mut hatching = runtime.hatching.lock();
        if hatching.as_ref() == Some(&generation) {
            *hatching = None;
        }
    });
}

/// 说一句（说话关着、还没孵化好、或离上一句太近时不说）。force：升级、进化，不看间隔。
fn say(app: &AppHandle, trigger: VoiceTrigger, gap_ms: i64, force: bool) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let record = state.pet.get();
    let Some(soul) = record.soul.clone() else {
        return;
    };
    if !state.settings.get().pet_talk || pet_window(app).is_none() {
        return;
    }
    let now = now_ms();
    let runtime = runtime();
    {
        let mut last = runtime.last_spoke.lock();
        if !force && now - *last < gap_ms {
            return;
        }
        *last = now;
    }
    let bones = bones_of(&record);
    let stats = current_stats(&bones, &record.growth);
    let locale = state.locale();
    let app = app.clone();
    std::thread::spawn(move || {
        let text = with_voice(&app, |runner| {
            speak_line(&app, runner, &bones, stats, &soul, trigger, &locale)
        });
        if let Some(text) = text {
            if let Some(state) = app.try_state::<AppState>() {
                if state.settings.get().pet_talk {
                    send_reaction(&app, json!({ "kind": "say", "text": text }));
                }
            }
        }
    });
}

// ── 任务事件接入口（tasks/pool.rs 的 state / notice / taskRemoved 调用） ─────

/// runtime 的 state 事件：记成长、换表情。一次状态变化里连升几级只说第一句。
pub fn on_task_state(app: &AppHandle, state: &Value) {
    let runtime = runtime();
    if let Some(id) = state.get("id").and_then(Value::as_str) {
        runtime.tasks.lock().insert(id.to_string(), state.clone());
    }
    if !runtime.started.load(Ordering::SeqCst) {
        return;
    }
    wake();
    let spoke_before = *runtime.last_spoke.lock();
    let events = runtime.tracker.lock().update(state);
    for event in events {
        let may_talk = *runtime.last_spoke.lock() == spoke_before;
        on_task_event(app, event, may_talk);
    }
    push_view_app(app);
}

pub fn on_task_removed(app: &AppHandle, id: &str) {
    let runtime = runtime();
    runtime.tasks.lock().remove(id);
    runtime.tracker.lock().forget(id);
    if runtime.started.load(Ordering::SeqCst) {
        push_view_app(app);
    }
}

/// runtime 的 notice 事件：目标完成是一件成就。
pub fn on_task_notice(app: &AppHandle, notice: &Value) {
    let runtime = runtime();
    if !runtime.started.load(Ordering::SeqCst) {
        return;
    }
    if notice.get("kind").and_then(Value::as_str) != Some("goal_complete") {
        return;
    }
    wake();
    if grow_by(app, Source::Goal, true) {
        send_reaction(app, json!({ "kind": "celebrate" }));
    }
    push_view_app(app);
}

/// 按存盘的位置摆好窗口；宠物在窗口里的位置变了就推给页面。
fn place(window: &WebviewWindow, position: Position) {
    let (area, scale) = area_for(&window.app_handle(), position);
    let (next, layout) = arrange(position, area);
    let _ = window.set_position(PhysicalPosition::new(
        (next.x * scale).round() as i32,
        (next.y * scale).round() as i32,
    ));
    let shared = runtime();
    let mut current = shared.layout.lock();
    if *current == layout {
        return;
    }
    *current = layout;
    drop(current);
    emit_to_pet(&window.app_handle(), "layout", layout.to_json());
}

/// 宠物窗口（隐藏起来 = 已关掉，推送和交互都按不存在处理）。
fn pet_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("pet")
        .filter(|window| window.is_visible().unwrap_or(false))
}

fn emit_to_pet(app: &AppHandle, name: &str, payload: Value) {
    if let Err(error) = app.emit_to("pet", &format!("pet:event:{name}"), payload) {
        log::warn!("推送宠物事件 {name} 失败: {error}");
    }
}

/// 页面还没加载完时先攒着，加载完由 on_page_load 补发。
fn send_reaction(app: &AppHandle, payload: Value) {
    if pet_window(app).is_none() {
        return;
    }
    let runtime = runtime();
    if runtime.loaded.load(Ordering::SeqCst) {
        emit_to_pet(app, "reaction", payload);
    } else {
        runtime.pending.lock().push(payload);
    }
}

/// 显示器拔掉 / 分辨率变了：把窗口夹回工作区（Electron 版的 reclamp）。
fn reclamp(app: &AppHandle) {
    let Some(window) = pet_window(app) else {
        return;
    };
    let shared = runtime();
    if shared.dragging.load(Ordering::SeqCst) {
        return;
    }
    let layout = *shared.layout.lock();
    let position = position_of(&window, layout);
    let (area, _) = area_for(app, position);
    let clamped = clamp_position(Some(position), area);
    place(&window, clamped);
}

/// 显示器布局的指纹：拔掉 / 改了分辨率 / 缩放时变化（Tauri 没有 Electron 的 screen 事件，只能轮询比对）。
fn monitor_signature(app: &AppHandle) -> String {
    let monitors = app.available_monitors().unwrap_or_default();
    let mut parts: Vec<String> = monitors
        .iter()
        .map(|monitor| {
            let area = monitor.work_area();
            format!(
                "{}:{}:{}:{}:{}",
                area.position.x,
                area.position.y,
                area.size.width,
                area.size.height,
                monitor.scale_factor()
            )
        })
        .collect();
    parts.sort();
    parts.join("|")
}

fn ensure_window(app: &AppHandle, state: &AppState) -> Option<WebviewWindow> {
    if let Some(window) = app.get_webview_window("pet") {
        let _ = window.show();
        return Some(window);
    }
    let record = state.pet.get();
    let position = match record.position {
        Some(position) => {
            let (area, _) = area_for(app, position);
            clamp_position(Some(position), area)
        }
        None => clamp_position(None, primary_area(app)),
    };
    let shared = runtime();
    shared.loaded.store(false, Ordering::SeqCst);
    shared.interactive.store(false, Ordering::SeqCst);
    shared.dragging.store(false, Ordering::SeqCst);
    shared.pending.lock().clear();
    let window = WebviewWindowBuilder::new(app, "pet", WebviewUrl::App("pet.html".into()))
        .title("omp-studio pet")
        .inner_size(WINDOW_W, WINDOW_H)
        .decorations(false)
        .transparent(true)
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focusable(false)
        .focused(false)
        .visible(false)
        .on_page_load(|window, payload| {
            if payload.event() != tauri::webview::PageLoadEvent::Finished {
                return;
            }
            let app = window.app_handle();
            let shared = runtime();
            shared.loaded.store(true, Ordering::SeqCst);
            let pending: Vec<Value> = shared.pending.lock().drain(..).collect();
            for reaction in pending {
                emit_to_pet(&app, "reaction", reaction);
            }
            if let Some(state) = app.try_state::<AppState>() {
                push_view(&app, &state);
            }
        })
        .build()
        .map_err(|error| {
            log::error!("创建宠物窗口失败: {error}");
            error
        })
        .ok()?;
    crate::features::native_input::disable_default_context_menus(AsRef::<tauri::Webview>::as_ref(
        &window,
    ));
    // 窗口被系统关掉（Alt+F4 等）：清掉拖动 / 页面加载状态（lib.rs 的关闭处理只把窗口隐藏起来）。
    window.on_window_event(|event| match event {
        tauri::WindowEvent::CloseRequested { .. } => {
            let shared = runtime();
            shared.dragging.store(false, Ordering::SeqCst);
            shared.interactive.store(false, Ordering::SeqCst);
        }
        tauri::WindowEvent::Destroyed => {
            let shared = runtime();
            shared.dragging.store(false, Ordering::SeqCst);
            shared.interactive.store(false, Ordering::SeqCst);
            shared.loaded.store(false, Ordering::SeqCst);
            shared.pending.lock().clear();
        }
        _ => {}
    });
    let _ = window.set_ignore_cursor_events(true);
    place(&window, position);
    let _ = window.show();
    Some(window)
}

/// 打开宠物窗口（已开着就什么也不做），没有魂就孵化一次。
fn show_window(app: &AppHandle, state: &AppState) {
    if ensure_window(app, state).is_some() {
        hatch(app);
    }
}

/// 跟着设置开关窗口；其余设置变化重推一次画面。
fn on_settings(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let runtime = runtime();
    if state.settings.get().pet_enabled {
        if pet_window(app).is_some() {
            push_view(app, &state);
        } else {
            show_window(app, &state);
        }
    } else if let Some(window) = app.get_webview_window("pet") {
        cancel_voices();
        runtime.dragging.store(false, Ordering::SeqCst);
        runtime.interactive.store(false, Ordering::SeqCst);
        runtime.loaded.store(false, Ordering::SeqCst);
        runtime.pending.lock().clear();
        let _ = window.destroy();
    }
}

/// 主窗口第一次淡入后调用一次：读 pet.json、按设置打开窗口。
pub fn start(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    // 未打包时 STUDIO_E2E_NO_PET=1（e2e 的默认）不起宠物：多一个窗口会干扰按"第一个窗口"取窗口的用例。
    if !state.is_packaged && std::env::var("STUDIO_E2E_NO_PET").ok().as_deref() == Some("1") {
        return;
    }
    let runtime = runtime();
    if runtime.started.swap(true, Ordering::SeqCst) {
        return;
    }
    // 文件里没有种子（第一次）或坏了时 parse_record 换了新种子：马上写下来，下次启动还是这只。
    state.pet.update(|_| {});
    state.pet.settle_branch();
    if let Some(pool) = state.pool.get() {
        let mut tasks = runtime.tasks.lock();
        let mut tracker = runtime.tracker.lock();
        for task in pool.list_tasks() {
            if let Some(id) = task.get("id").and_then(Value::as_str) {
                // 旧会话一上来就是整段的累计：第一次读到只当基准，不算刚发生的事。
                tracker.update(&task);
                tasks.insert(id.to_string(), task);
            }
        }
    }
    wake();
    let handle = app.clone();
    app.listen("studio:event:settings", move |_event| {
        // Windows 上在事件处理里同步建 webview 会死锁（Tauri 文档），放到单独的线程。
        let handle = handle.clone();
        std::thread::spawn(move || on_settings(&handle));
    });
    spawn_cursor_monitor(app.clone());
    spawn_sleep_watcher(app.clone());
    // 窗口在单独的线程里建（setup 路径同理），不挡首帧。
    let handle = app.clone();
    std::thread::spawn(move || on_settings(&handle));
}

/// 退出：取消进行中的 omp 调用、关掉宠物窗口、等 pet.json 写完。
pub fn shutdown(app: &AppHandle) {
    cancel_voices();
    let runtime = runtime();
    runtime.dragging.store(false, Ordering::SeqCst);
    runtime.interactive.store(false, Ordering::SeqCst);
    runtime.pending.lock().clear();
    if let Some(window) = app.get_webview_window("pet") {
        let _ = window.destroy();
    }
    if let Some(state) = app.try_state::<AppState>() {
        state.pet.flush();
    }
}

fn view(state: &AppState) -> Value {
    let record = state.pet.get();
    let bones = bones_of(&record);
    let level = level_of(record.growth.xp);
    let stats = current_stats(&bones, &record.growth);
    let settings = state.settings.get();
    let locale = state.locale();
    json!({
        "bones": bones,
        "stage": stage_of(level),
        "branch": record.branch,
        "level": level,
        "levelXp": record.growth.xp - xp_for_level(level),
        "levelXpNeeded": if level >= MAX_LEVEL { 0 } else { xp_for_level(level + 1) - xp_for_level(level) },
        "stats": stats,
        "growth": record.growth.stat_growth,
        "soul": record.soul,
        "days": record.growth.totals.daily,
        "streak": live_streak(&record.growth),
        "mood": mood(),
        "talk": settings.pet_talk,
        "locale": if locale.to_ascii_lowercase().starts_with("zh") { "zh-CN" } else { "en" },
        "theme": if settings.theme == "system" { Value::Null } else { json!(settings.theme) },
        "reduceMotion": settings.reduce_motion,
    })
}

fn push_view(app: &AppHandle, state: &AppState) {
    if pet_window(app).is_none() {
        return;
    }
    emit_to_pet(app, "view", view(state));
}

// ── 交互 ────────────────────────────────────────────────────────────────

fn pet_it(app: &AppHandle, state: &AppState) {
    if !runtime().started.load(Ordering::SeqCst) {
        return;
    }
    wake();
    send_reaction(app, json!({ "kind": "hearts" }));
    grow_by(app, Source::Pet, true);
    push_view(app, state);
    say(app, VoiceTrigger::Pet, PET_TALK_GAP_MS, false);
}

fn rename_pet(state: &AppState, value: &Value) -> Result<Value, String> {
    if !runtime().started.load(Ordering::SeqCst) {
        return Ok(Value::Null);
    }
    let name = value.as_str().unwrap_or("").trim();
    if name.is_empty() || name.encode_utf16().count() > PET_NAME_MAX_CHARS {
        let zh = state.locale().to_ascii_lowercase().starts_with("zh");
        return Err(if zh {
            "名字要 1–24 个字".into()
        } else {
            "Names are 1–24 characters".into()
        });
    }
    let name = name.to_string();
    let now = now_ms();
    state.pet.update(|record| {
        record.soul = Some(match record.soul.take() {
            Some(mut soul) => {
                soul.name = name.clone();
                soul
            }
            None => Soul {
                name: name.clone(),
                personality: String::new(),
                hatched_at: now,
            },
        });
    });
    Ok(Value::Null)
}

fn rehatch(app: &AppHandle, state: &AppState) {
    if !runtime().started.load(Ordering::SeqCst) {
        return;
    }
    cancel_voices();
    state.pet.update(|record| {
        let fresh = newborn();
        record.seed = fresh.seed;
        record.species = fresh.species;
        record.branch = None;
        record.soul = None;
        record.growth = empty_growth();
    });
    log::info!("pet rehatched");
    push_view(app, state);
    hatch(app);
}

fn set_interactive(app: &AppHandle, on: bool) {
    let shared = runtime();
    // 拖动中光标可能甩出宠物：这时不能放鼠标穿透，否则松开键的事件到不了页面。
    if shared.dragging.load(Ordering::SeqCst) {
        return;
    }
    shared.interactive.store(on, Ordering::SeqCst);
    if let Some(window) = app.get_webview_window("pet") {
        let _ = window.set_ignore_cursor_events(!on);
    }
}

fn set_editing(window: &WebviewWindow, on: bool) {
    // 平时不可聚焦（点宠物不抢走用户正在打字的窗口）；改名、确认框打开时临时可聚焦并拿到焦点，结束还回去。
    let _ = window.set_focusable(on);
    if on {
        let _ = window.set_focus();
    }
}

fn start_drag(app: &AppHandle) {
    let shared = runtime();
    if shared.dragging.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(window) = app.get_webview_window("pet") else {
        shared.dragging.store(false, Ordering::SeqCst);
        return;
    };
    let (Ok(cursor), Ok(origin)) = (window.cursor_position(), window.outer_position()) else {
        shared.dragging.store(false, Ordering::SeqCst);
        return;
    };
    let offset = (cursor.x - origin.x as f64, cursor.y - origin.y as f64);
    let app = app.clone();
    std::thread::spawn(move || {
        let shared = runtime();
        while shared.dragging.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(DRAG_FRAME_MS));
            let Some(window) = app.get_webview_window("pet") else {
                break;
            };
            if let Ok(cursor) = window.cursor_position() {
                let _ = window.set_position(PhysicalPosition::new(
                    (cursor.x - offset.0).round() as i32,
                    (cursor.y - offset.1).round() as i32,
                ));
            }
        }
    });
}

fn end_drag(app: &AppHandle) {
    let shared = runtime();
    if !shared.dragging.swap(false, Ordering::SeqCst) {
        return;
    }
    let Some(window) = app.get_webview_window("pet") else {
        return;
    };
    let layout = *shared.layout.lock();
    let position = position_of(&window, layout);
    let (area, _) = area_for(app, position);
    let clamped = clamp_position(Some(position), area);
    place(&window, clamped);
    if let Some(state) = app.try_state::<AppState>() {
        let old = state.pet.get().position;
        if old
            .map(|old| old.x != clamped.x || old.y != clamped.y)
            .unwrap_or(true)
        {
            state.pet.update(|record| {
                record.position = Some(Position {
                    x: clamped.x.round(),
                    y: clamped.y.round(),
                })
            });
        }
    }
}

/// 光标轮询：宠物框（矩形）里没有 forward 的 mousemove，所以由这里决定什么时候让窗口接住鼠标；
/// 指针进了宠物框才打开交互，页面自己再按 data-pet-hit 决定浮层上的穿透。眼睛跟着光标也是这里算。
fn spawn_cursor_monitor(app: AppHandle) {
    std::thread::spawn(move || {
        let mut last_cursor = (f64::NAN, f64::NAN);
        let mut last_gaze = (0, 0);
        let mut last_gaze_at = Instant::now() - Duration::from_millis(GAZE_MS);
        let mut signature = monitor_signature(&app);
        let mut monitor_tick = 0u32;
        loop {
            std::thread::sleep(Duration::from_millis(CURSOR_POLL_MS));
            // 大约每秒对一次显示器布局：拔掉显示器 / 改分辨率后把宠物夹回工作区。
            monitor_tick += 1;
            if monitor_tick >= 10 {
                monitor_tick = 0;
                let next = monitor_signature(&app);
                if next != signature {
                    signature = next;
                    reclamp(&app);
                }
            }
            let Some(window) = app.get_webview_window("pet") else {
                continue;
            };
            if !window.is_visible().unwrap_or(false) {
                continue;
            }
            let (Ok(cursor), Ok(origin)) = (window.cursor_position(), window.outer_position())
            else {
                continue;
            };
            let runtime = runtime();
            if runtime.dragging.load(Ordering::SeqCst) {
                last_cursor = (cursor.x, cursor.y);
                continue;
            }
            let layout = *runtime.layout.lock();
            let scale = window.scale_factor().unwrap_or(1.0);
            let sprite_x = origin.x as f64 + layout.x * scale;
            let sprite_y = origin.y as f64 + layout.y * scale;
            let inside_sprite = cursor.x >= sprite_x
                && cursor.x < sprite_x + SPRITE_W * scale
                && cursor.y >= sprite_y
                && cursor.y < sprite_y + SPRITE_H * scale;
            let inside_window = cursor.x >= origin.x as f64
                && cursor.x < origin.x as f64 + WINDOW_W * scale
                && cursor.y >= origin.y as f64
                && cursor.y < origin.y as f64 + WINDOW_H * scale;
            let moved =
                (cursor.x - last_cursor.0).abs() > 0.5 || (cursor.y - last_cursor.1).abs() > 0.5;
            let interactive = runtime.interactive.load(Ordering::SeqCst);
            if inside_sprite && moved && !interactive {
                runtime.interactive.store(true, Ordering::SeqCst);
                let _ = window.set_ignore_cursor_events(false);
            } else if interactive && !inside_window {
                runtime.interactive.store(false, Ordering::SeqCst);
                let _ = window.set_ignore_cursor_events(true);
            }
            if moved && last_gaze_at.elapsed() >= Duration::from_millis(GAZE_MS) {
                last_gaze_at = Instant::now();
                let center_x = sprite_x + SPRITE_W * scale / 2.0;
                let center_y = sprite_y + SPRITE_H * scale * 0.6;
                let side = |delta: f64, half: f64| {
                    if delta > half {
                        1
                    } else if delta < -half {
                        -1
                    } else {
                        0
                    }
                };
                let gaze = (
                    side(cursor.x - center_x, SPRITE_W * scale / 2.0),
                    side(cursor.y - center_y, SPRITE_H * scale / 2.0),
                );
                if gaze != last_gaze {
                    last_gaze = gaze;
                    emit_to_pet(&app, "gaze", json!({ "x": gaze.0, "y": gaze.1 }));
                }
            }
            last_cursor = (cursor.x, cursor.y);
        }
    });
}

fn open_studio(app: &AppHandle, state: &AppState) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.show();
        let _ = main.unminimize();
        let _ = main.set_focus();
    }
    if let Some(pool) = state.pool.get() {
        let waiting = pool
            .list_tasks()
            .into_iter()
            .find(|task| task.get("status").and_then(Value::as_str) == Some("needs_you"));
        if let Some(id) = waiting.and_then(|task| task.get("id").cloned()) {
            crate::events::emit(app, "focusTask", id);
        }
    }
}

fn show_menu(app: &AppHandle, state: &AppState, window: &WebviewWindow) {
    let zh = state.locale().to_ascii_lowercase().starts_with("zh");
    let label = |cn: &'static str, en: &'static str| -> &'static str {
        if zh {
            cn
        } else {
            en
        }
    };
    let talk = state.settings.get().pet_talk;
    let result = (|| -> tauri::Result<()> {
        let pet = MenuItem::with_id(app, "pet-pet", label("摸摸", "Pet"), true, None::<&str>)?;
        let card = MenuItem::with_id(
            app,
            "pet-card",
            label("属性卡", "Stats card"),
            true,
            None::<&str>,
        )?;
        let talk_item = CheckMenuItem::with_id(
            app,
            "pet-talk",
            label("说话", "Talk"),
            true,
            talk,
            None::<&str>,
        )?;
        let separator = PredefinedMenuItem::separator(app)?;
        let rehatch = MenuItem::with_id(
            app,
            "pet-rehatch",
            label("重新孵化…", "Hatch a new pet…"),
            true,
            None::<&str>,
        )?;
        let separator2 = PredefinedMenuItem::separator(app)?;
        let open = MenuItem::with_id(
            app,
            "pet-open",
            label("打开 omp-studio", "Open omp-studio"),
            true,
            None::<&str>,
        )?;
        let hide = MenuItem::with_id(
            app,
            "pet-hide",
            label("隐藏宠物", "Hide pet"),
            true,
            None::<&str>,
        )?;
        let menu = Menu::with_items(
            app,
            &[
                &pet as &dyn tauri::menu::IsMenuItem<_>,
                &card,
                &separator,
                &talk_item,
                &rehatch,
                &separator2,
                &open,
                &hide,
            ],
        )?;
        window.popup_menu(&menu)
    })();
    if let Err(error) = result {
        log::warn!("宠物右键菜单失败: {error}");
    }
}

fn toggle_setting(
    app: &AppHandle,
    state: &AppState,
    patch: impl FnOnce(&mut crate::settings::StudioSettings),
) {
    let next = state.settings.update_fields(patch);
    crate::events::emit_settings(app, &next);
}

pub fn handle_menu_event(app: &AppHandle, id: &str) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    match id {
        "pet-pet" => pet_it(app, &state),
        "pet-card" => send_reaction(app, json!({ "kind": "card" })),
        "pet-talk" => toggle_setting(app, &state, |settings| {
            settings.pet_talk = !settings.pet_talk
        }),
        "pet-rehatch" => send_reaction(app, json!({ "kind": "confirmRehatch" })),
        "pet-open" => open_studio(app, &state),
        "pet-hide" => toggle_setting(app, &state, |settings| settings.pet_enabled = false),
        _ => {}
    }
}

// ── IPC ─────────────────────────────────────────────────────────────────

/// 宠物窗口的 window.pet（src/bridge/pet.ts）调进来的唯一命令。
#[tauri::command]
pub async fn pet_invoke(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
    args: Vec<Value>,
) -> Result<Value, String> {
    if window.label() != "pet" {
        return Err("发送方不是宠物窗口".into());
    }
    let arg0 = args.first().cloned().unwrap_or(Value::Null);
    let state = app.state::<AppState>();
    match name.as_str() {
        "getView" => Ok(view(&state)),
        "getLayout" => Ok(runtime().layout.lock().to_json()),
        "rename" => {
            let result = rename_pet(&state, &arg0)?;
            push_view(&app, &state);
            Ok(result)
        }
        "dragStart" => {
            start_drag(&app);
            Ok(Value::Null)
        }
        "dragEnd" => {
            end_drag(&app);
            Ok(Value::Null)
        }
        "setInteractive" => {
            set_interactive(&app, arg0.as_bool().unwrap_or(false));
            Ok(Value::Null)
        }
        "pet" => {
            pet_it(&app, &state);
            Ok(Value::Null)
        }
        "openStudio" => {
            open_studio(&app, &state);
            Ok(Value::Null)
        }
        "menu" => {
            show_menu(&app, &state, &window);
            Ok(Value::Null)
        }
        "setEditing" => {
            set_editing(&window, arg0.as_bool().unwrap_or(false));
            Ok(Value::Null)
        }
        "rehatch" => {
            rehatch(&app, &state);
            Ok(Value::Null)
        }
        other => Err(format!("unknown pet command: {other}")),
    }
}

// ── 主窗口的命令（commands::dispatch 直接转发到这里） ──────────────────────

/// 设置页、`/pet` 用的 petAction / renamePet / getPetSpend。
pub fn dispatch(
    app: &AppHandle,
    state: &AppState,
    name: &str,
    args: &[Value],
) -> Option<Result<Value, String>> {
    match name {
        "petAction" => Some(pet_action(app, state, args.first().unwrap_or(&Value::Null))),
        "renamePet" => Some(
            rename_pet(state, args.first().unwrap_or(&Value::Null)).map(|value| {
                push_view(app, state);
                value
            }),
        ),
        "getPetSpend" => Some(Ok(pet_spend(state))),
        _ => None,
    }
}

fn pet_action(app: &AppHandle, state: &AppState, action: &Value) -> Result<Value, String> {
    let action = action.as_str().unwrap_or("");
    if action != "pet" && action != "card" {
        return Err("petAction 只支持 pet / card".into());
    }
    if !runtime().started.load(Ordering::SeqCst) {
        return Ok(Value::Null);
    }
    if !state.settings.get().pet_enabled {
        let next = state
            .settings
            .update_fields(|settings| settings.pet_enabled = true);
        crate::events::emit_settings(app, &next);
    }
    // 窗口被系统关掉（Alt+F4 等）时 petEnabled 还是 true：这里重新打开。
    if pet_window(app).is_none() {
        show_window(app, state);
    }
    let Some(window) = app.get_webview_window("pet") else {
        return Ok(Value::Null);
    };
    let _ = window.show();
    if action == "pet" {
        pet_it(app, state);
    } else {
        send_reaction(app, json!({ "kind": "card" }));
    }
    Ok(Value::Null)
}

/// 设置页看的花费：宠物没启动过（e2e 默认不起）时 null。
fn pet_spend(state: &AppState) -> Value {
    if !runtime().started.load(Ordering::SeqCst) {
        return Value::Null;
    }
    let record = state.pet.get();
    let today = day_key(0);
    let today_spend = if record.spend.day.as_deref() == Some(today.as_str()) {
        record.spend.today
    } else {
        VoiceSpend::default()
    };
    json!({ "today": today_spend, "total": record.spend.total })
}

// ── 测试 ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(n: u128) -> String {
        format!("00000000-0000-4000-8000-{n:012x}")
    }

    #[test]
    fn bones_are_deterministic() {
        let first = roll_bones(&seed(1), &SPECIES);
        let second = roll_bones(&seed(1), &SPECIES);
        assert_eq!(first.species, second.species);
        assert_eq!(first.rarity, second.rarity);
        assert_eq!(first.hat, second.hat);
        assert_eq!(first.shiny, second.shiny);
        assert_eq!(first.stats, second.stats);
        assert_ne!(roll_bones(&seed(2), &SPECIES).stats, first.stats);
    }

    #[test]
    fn hat_never_exceeds_rarity() {
        for n in 0..200u128 {
            let bones = roll_bones(&seed(n), &SPECIES);
            if bones.rarity == "common" {
                assert_eq!(bones.hat, "none");
            }
        }
    }

    #[test]
    fn stored_species_wins_over_the_seed() {
        let mut record = newborn();
        record.species = "mecha".into();
        assert_eq!(bones_of(&record).species, "mecha");
    }

    #[test]
    fn level_stage_and_branch_rules() {
        assert_eq!(level_of(0), 1);
        assert_eq!(level_of(72), 2);
        assert_eq!(level_of(xp_for_level(45)), 45);
        assert_eq!(stage_of(1), "egg");
        assert_eq!(stage_of(5), "baby");
        assert_eq!(stage_of(45), "adult");
        assert_eq!(stage_of(MAX_LEVEL), "awakened");
        assert_eq!(
            branch_of(Stats {
                chaos: 60,
                debugging: 20,
                ..Stats::default()
            }),
            "mischief"
        );
        assert_eq!(
            branch_of(Stats {
                chaos: 40,
                debugging: 40,
                ..Stats::default()
            }),
            "steady"
        );
    }

    #[test]
    fn petting_counts_once_per_day_and_levels_up() {
        let growth = empty_growth();
        let step = apply_event(&growth, Source::Pet);
        // 签到 70 + 摸一下 2：Lv1 的宠物第一次被摸就升到 Lv2。
        assert_eq!(step.growth.xp, 72);
        assert_eq!(step.level_up, Some(2));
        assert_eq!(step.evolved, None);
        assert_eq!(step.growth.totals.daily, 1);
        assert_eq!(step.growth.totals.pet, 1);

        let mut capped = step.growth;
        for _ in 0..20 {
            capped = apply_event(&capped, Source::Pet).growth;
        }
        assert_eq!(capped.totals.pet, 10, "摸一下每天最多算 10 次");
        assert_eq!(capped.totals.daily, 1, "签到每天只算一次");
        assert_eq!(capped.stat_growth.snark, 2, "每 5 次毒舌 +1");
    }

    #[test]
    fn streak_continues_after_yesterday() {
        let mut growth = empty_growth();
        growth.day = Some(day_key(-1));
        growth.streak = 4;
        let step = apply_event(&growth, Source::Pet);
        assert_eq!(step.growth.streak, 5);
        assert_eq!(step.growth.xp, 70 + 12 * 4 + 2);
    }

    #[test]
    fn streak_breaks_after_a_gap() {
        let mut growth = empty_growth();
        growth.day = Some(day_key(-3));
        growth.streak = 9;
        let step = apply_event(&growth, Source::Pet);
        assert_eq!(step.growth.streak, 1);
        assert_eq!(step.growth.xp, 72);
        assert_eq!(live_streak(&step.growth), 1);
    }

    #[test]
    fn record_parsing_keeps_position_and_spend_when_the_seed_is_broken() {
        let raw = json!({
            "seed": "not-a-uuid",
            "position": { "x": 12, "y": 34 },
            "spend": { "day": "2026-12-11", "today": { "calls": 2, "tokens": 10, "cost": 0.5 } }
        });
        let record = parse_record(Some(&raw));
        assert!(is_uuid(&record.seed));
        assert_eq!(record.position, Some(Position { x: 12.0, y: 34.0 }));
        assert_eq!(record.spend.today.calls, 2);
        assert_eq!(record.spend.total.calls, 0);
    }

    #[test]
    fn old_records_without_species_use_the_first_seven() {
        let seed = seed(7);
        let raw = json!({ "seed": seed, "branch": "steady" });
        let record = parse_record(Some(&raw));
        assert!(SPECIES[..FIRST_SPECIES].contains(&record.species.as_str()));
        assert_eq!(
            record.species,
            roll_bones(&seed, &SPECIES[..FIRST_SPECIES]).species
        );
        assert_eq!(record.branch.as_deref(), Some("steady"));
    }

    #[test]
    fn growth_parsing_tolerates_bad_fields() {
        let raw = json!({
            "xp": 72,
            "streak": "nine",
            "day": "2026-12-11",
            "totals": { "pet": 3, "todoPhase": 1 },
            "today": { "pet": -4 },
            "statGrowth": { "snark": 2 },
            "achieved": ["a", "", "b"]
        });
        let growth = parse_growth(Some(&raw));
        assert_eq!(growth.xp, 72);
        assert_eq!(growth.streak, 0);
        assert_eq!(growth.totals.pet, 3);
        assert_eq!(growth.totals.todo_phase, 1);
        assert_eq!(growth.today.pet, 0);
        assert_eq!(growth.stat_growth.snark, 2);
        assert_eq!(growth.achieved, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn pet_store_roundtrips_the_seed_and_position() {
        let dir = std::env::temp_dir().join(format!("omp-studio-pet-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pet.json");
        let store = PetService::load(file.clone());
        assert!(!file.exists(), "读文件时不写盘，启动时才落下新种子");
        let created = store.update(|_| {});
        assert!(is_uuid(&created.seed));
        assert!(file.exists(), "启动时把种子写下来");

        store.update(|record| record.position = Some(Position { x: 12.0, y: 34.0 }));
        let reloaded = PetService::load(file.clone());
        assert_eq!(reloaded.get().seed, created.seed);
        assert_eq!(reloaded.get().position, Some(Position { x: 12.0, y: 34.0 }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arrange_puts_the_pet_at_the_bottom_and_flips_near_the_top() {
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let (position, layout) = arrange(Position { x: 0.0, y: 610.0 }, area);
        assert_eq!(position, Position { x: 0.0, y: 610.0 });
        assert_eq!(
            layout,
            Layout {
                x: 40.0,
                y: 284.0,
                below: false
            }
        );

        let (position, layout) = arrange(Position { x: 0.0, y: -100.0 }, area);
        assert_eq!(position, Position { x: 0.0, y: 184.0 });
        assert_eq!(
            layout,
            Layout {
                x: 40.0,
                y: 0.0,
                below: true
            }
        );
    }

    #[test]
    fn clamp_keeps_the_sprite_on_screen_and_defaults_to_bottom_right() {
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        assert_eq!(
            clamp_position(None, area),
            Position {
                x: 1920.0 - WINDOW_W - 24.0,
                y: 1080.0 - WINDOW_H,
            }
        );
        let clamped = clamp_position(
            Some(Position {
                x: -500.0,
                y: 5000.0,
            }),
            area,
        );
        assert_eq!(clamped.x, -HOME_X);
        assert_eq!(clamped.y, 1080.0 - SPRITE_H - HOME_Y);
        let (position, layout) = arrange(clamped, area);
        assert_eq!(position.x, 0.0);
        // 窗口贴屏幕左边，宠物也贴窗口左边（sprite 在屏幕 x = 0）。
        assert_eq!(layout.x, 0.0);
    }

    #[test]
    fn output_xp_follows_the_daily_curve() {
        let growth = empty_growth();
        let first = apply_output(&growth, 50_000);
        assert_eq!(first.growth.totals.output, 50_000);
        assert_eq!(output_xp(50_000), 94);
        assert_eq!(first.growth.xp, 70 + 94);
        let second = apply_output(&first.growth, 50_000);
        assert_eq!(second.growth.totals.output, 100_000);
        assert_eq!(second.growth.xp, 70 + output_xp(100_000));
    }

    #[test]
    fn achievements_count_once_and_stop_at_the_daily_cap() {
        let mut growth = empty_growth();
        let mut counted = 0;
        for index in 0..11 {
            let key = format!("todo:t:{index}");
            let step = apply_achievement(&growth, Source::TodoPhase, &key).expect("new key");
            if step.growth.totals.todo_phase > growth.totals.todo_phase {
                counted += 1;
            }
            growth = step.growth;
        }
        assert_eq!(counted, 10, "每个待办阶段每天最多算 10 次");
        assert_eq!(growth.achieved.len(), 11);
        assert!(apply_achievement(&growth, Source::TodoPhase, "todo:t:0").is_none());
    }

    #[test]
    fn tracker_recognizes_turn_gate_recovery_and_output() {
        let mut tracker = PetTaskTracker::default();
        let state = |id: &str, status: &str, output: i64| {
            json!({
                "id": id,
                "status": status,
                "sessionUsage": { "tokens": { "input": 10, "output": output, "cacheRead": 0, "cacheWrite": 0 } },
                "todoPhases": [],
                "prNumber": null,
                "cwd": "C:/work",
            })
        };
        assert!(tracker.update(&state("t1", "running", 0)).is_empty());
        assert_eq!(
            tracker.update(&state("t1", "idle", 0)),
            vec![PetTaskEvent::Counted { kind: Source::Turn }]
        );
        assert!(tracker.update(&state("t2", "needs_you", 0)).is_empty());
        assert_eq!(
            tracker.update(&state("t2", "running", 0)),
            vec![PetTaskEvent::Counted { kind: Source::Gate }]
        );
        assert!(tracker.update(&state("t3", "running", 0)).is_empty());
        assert_eq!(
            tracker.update(&state("t3", "error", 0)),
            vec![PetTaskEvent::Counted {
                kind: Source::Error
            }]
        );
        assert!(tracker.update(&state("t3", "running", 0)).is_empty());
        assert_eq!(
            tracker.update(&state("t3", "idle", 0)),
            vec![
                PetTaskEvent::Counted { kind: Source::Turn },
                PetTaskEvent::Counted {
                    kind: Source::Recovered
                },
            ]
        );
        assert!(tracker.update(&state("t4", "running", 0)).is_empty());
        assert_eq!(
            tracker.update(&state("t4", "running", 120)),
            vec![PetTaskEvent::Output { tokens: 120 }]
        );
    }

    #[test]
    fn voice_spend_resets_today_on_a_new_day() {
        let first = add_spend(
            &Spend::default(),
            VoiceSpend {
                calls: 1,
                tokens: 10,
                cost: 0.5,
            },
            "2026-12-11",
        );
        assert_eq!(first.today.calls, 1);
        assert_eq!(first.total.tokens, 10);
        let same = add_spend(
            &first,
            VoiceSpend {
                calls: 1,
                tokens: 5,
                cost: 0.25,
            },
            "2026-12-11",
        );
        assert_eq!(same.today.calls, 2);
        assert!((same.total.cost - 0.75).abs() < 1e-9);
        let next = add_spend(
            &same,
            VoiceSpend {
                calls: 1,
                tokens: 1,
                cost: 0.0,
            },
            "2026-12-12",
        );
        assert_eq!(next.today.calls, 1);
        assert_eq!(next.total.calls, 3);
    }

    #[test]
    fn voice_model_prefers_tiny() {
        assert_eq!(choose_voice_model(None), "@smol");
        assert_eq!(
            choose_voice_model(Some(&json!({ "tiny": "openai/x" }))),
            "@tiny"
        );
        assert_eq!(
            choose_voice_model(Some(&json!({ "smol": "openai/x" }))),
            "@smol"
        );
    }

    #[test]
    fn json_output_takes_the_last_assistant_message_and_usage() {
        let stdout = concat!(
            "{\"type\":\"message_start\"}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"hi\"}],\"usage\":{\"totalTokens\":12,\"cost\":{\"total\":0.1}}}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"user\",\"content\":[]}}\n",
            "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"yo\"}],\"usage\":{\"totalTokens\":30,\"cost\":{\"total\":0.2}}}}\n"
        );
        let (text, spend) = parse_json_output(stdout);
        assert_eq!(text, "yo");
        let spend = spend.expect("assistant replies have usage");
        assert_eq!(spend.calls, 1);
        assert_eq!(spend.tokens, 42);
        assert!((spend.cost - 0.3).abs() < 1e-9);
    }
}
