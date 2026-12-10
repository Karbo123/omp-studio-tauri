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
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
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

/// 目前只有"摸一下"和每天第一次事件的签到会产生成长；任务事件（turn / gate / …）等接入任务状态流时再加，
/// 规则见 `src/shared/pet/growth.ts`。pet.json 里的 totals / today 仍然保留全部字段，和 Electron 版一致。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Pet,
    Daily,
}

impl Source {
    /// （经验、每天上限、每几次给哪项属性 +1、给属性的间隔）
    fn rule(self) -> (i64, i64, Option<usize>, i64) {
        match self {
            Source::Pet => (2, 10, Some(4), 5),
            Source::Daily => (0, 1, None, 1),
        }
    }
}

impl Counts {
    fn get(self, source: Source) -> i64 {
        match source {
            Source::Pet => self.pet,
            Source::Daily => self.daily,
        }
    }

    fn add(&mut self, source: Source, value: i64) {
        match source {
            Source::Pet => self.pet += value,
            Source::Daily => self.daily += value,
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
            .filter(|key| !key.is_empty() && key.chars().count() <= 500)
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
    if name.trim().is_empty() || name.chars().count() > PET_NAME_MAX_CHARS {
        return None;
    }
    let personality = record.get("personality")?.as_str()?;
    if personality.chars().count() > PET_PERSONALITY_MAX_CHARS {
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
}

impl PetService {
    pub fn load(file: PathBuf) -> Self {
        let raw = crate::settings::read_json_file(&file);
        let record = parse_record(raw.as_ref());
        let service = Self {
            file,
            record: Mutex::new(record),
        };
        // 第一次启动（或种子坏了）时马上把新种子写下来，下次启动还是这只。
        service.save(&service.get());
        service
    }

    pub fn get(&self) -> PetRecord {
        self.record.lock().clone()
    }

    pub fn update(&self, patch: impl FnOnce(&mut PetRecord)) -> PetRecord {
        let next = {
            let mut guard = self.record.lock();
            patch(&mut guard);
            guard.clone()
        };
        self.save(&next);
        next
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

/// 把存盘的位置夹到工作区里：保证宠物本身整个看得见；没摆过（None）时放在主屏工作区底部正中。
fn clamp_position(position: Option<Position>, area: Rect) -> Position {
    let Some(position) = position else {
        return Position {
            x: area.x + (area.w - WINDOW_W) / 2.0,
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

/// 宠物所在显示器的工作区（DIP）和那块屏的缩放比例。
fn area_for(window: &WebviewWindow, position: Position) -> (Rect, f64) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let monitor = window
        .monitor_from_point((position.x + HOME_X) * scale, (position.y + HOME_Y) * scale)
        .ok()
        .flatten()
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten());
    match monitor {
        Some(monitor) => (rect_from_monitor(&monitor), monitor.scale_factor()),
        None => (
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
            scale,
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
}

static RUNTIME: Mutex<Option<Arc<Runtime>>> = Mutex::new(None);

/// 按存盘的位置摆好窗口；宠物在窗口里的位置变了就推给页面。
fn place(window: &WebviewWindow, position: Position) {
    let (area, scale) = area_for(window, position);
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

fn emit_to_pet(app: &AppHandle, name: &str, payload: Value) {
    if let Err(error) = app.emit_to("pet", &format!("pet:event:{name}"), payload) {
        log::warn!("推送宠物事件 {name} 失败: {error}");
    }
}

/// 页面还没加载完时先攒着，加载完由 on_page_load 补发。
fn send_reaction(app: &AppHandle, payload: Value) {
    let runtime = runtime();
    if runtime.loaded.load(Ordering::SeqCst) {
        emit_to_pet(app, "reaction", payload);
    } else {
        runtime.pending.lock().push(payload);
    }
}

fn ensure_window(app: &AppHandle, state: &AppState) -> Option<WebviewWindow> {
    if let Some(window) = app.get_webview_window("pet") {
        let _ = window.show();
        return Some(window);
    }
    let record = state.pet.get();
    let position = record
        .position
        .unwrap_or_else(|| clamp_position(None, primary_area(app)));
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
    let _ = window.set_ignore_cursor_events(true);
    place(&window, position);
    let _ = window.show();
    Some(window)
}

/// 跟着设置开关窗口；其余设置变化重推一次画面。
fn on_settings(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if state.settings.get().pet_enabled {
        if ensure_window(app, &state).is_some() {
            push_view(app, &state);
        }
    } else if let Some(window) = app.get_webview_window("pet") {
        let _ = window.hide();
    }
}

/// 主窗口第一次淡入后调用一次：读 pet.json、按设置打开窗口。
pub fn start(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.pet.settle_branch();
    }
    // 设置变化（setPetEnabled / setPetTalk / 主题 / 语言 / 减少动效）重推画面；开关时显示 / 隐藏窗口。
    let handle = app.clone();
    app.listen("studio:event:settings", move |_event| {
        // Windows 上在事件处理里同步建 webview 会死锁（Tauri 文档），放到单独的线程。
        let handle = handle.clone();
        std::thread::spawn(move || on_settings(&handle));
    });
    on_settings(app);
    spawn_cursor_monitor(app.clone());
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
        "mood": mood(state),
        "talk": settings.pet_talk,
        "locale": if locale.to_ascii_lowercase().starts_with("zh") { "zh-CN" } else { "en" },
        "theme": if settings.theme == "system" { Value::Null } else { json!(settings.theme) },
        "reduceMotion": settings.reduce_motion,
    })
}

fn mood(state: &AppState) -> &'static str {
    let tasks = state
        .pool
        .get()
        .map(|pool| pool.list_tasks())
        .unwrap_or_default();
    let mut error = false;
    let mut running = false;
    for task in &tasks {
        match task.get("status").and_then(Value::as_str).unwrap_or("") {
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

fn push_view(app: &AppHandle, state: &AppState) {
    if app.get_webview_window("pet").is_none() {
        return;
    }
    emit_to_pet(app, "view", view(state));
}

// ── 交互 ────────────────────────────────────────────────────────────────

fn pet_it(app: &AppHandle, state: &AppState) {
    let record = state.pet.get();
    let step = apply_event(&record.growth, Source::Pet);
    state.pet.update(|record| record.growth = step.growth);
    state.pet.settle_branch();
    send_reaction(app, json!({ "kind": "hearts" }));
    if let Some(stage) = step.evolved {
        send_reaction(app, json!({ "kind": "evolve", "stage": stage }));
    } else if let Some(level) = step.level_up {
        send_reaction(app, json!({ "kind": "levelUp", "level": level }));
    }
    push_view(app, state);
}

fn rename_pet(state: &AppState, value: &Value) -> Result<Value, String> {
    let name = value.as_str().unwrap_or("").trim();
    if name.is_empty() || name.chars().count() > PET_NAME_MAX_CHARS {
        let zh = state.locale().to_ascii_lowercase().starts_with("zh");
        return Err(if zh {
            "名字要 1–24 个字".into()
        } else {
            "Names are 1–24 characters".into()
        });
    }
    let name = name.to_string();
    let now = chrono::Local::now().timestamp_millis();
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
    let (area, _) = area_for(&window, position);
    let clamped = clamp_position(Some(position), area);
    place(&window, clamped);
    if let Some(state) = app.try_state::<AppState>() {
        let old = state.pet.get().position;
        let moved = old
            .map(|old| (old.x - clamped.x).abs() > 0.5 || (old.y - clamped.y).abs() > 0.5)
            .unwrap_or(true);
        if moved {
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
        loop {
            std::thread::sleep(Duration::from_millis(CURSOR_POLL_MS));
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
            if moved {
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
                &talk_item,
                &separator,
                &rehatch,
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

// ── 主窗口的命令（commands/mod.rs 接线前先留在这里） ────────────────────────

/// 设置页、`/pet` 用的 petAction / renamePet / getPetSpend。
/// 接线：`commands::dispatch` 在 match 前加一行
/// `if let Some(result) = crate::pet::dispatch(app, state, name, args) { return result; }`。
#[allow(dead_code)]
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

#[allow(dead_code)]
fn pet_action(app: &AppHandle, state: &AppState, action: &Value) -> Result<Value, String> {
    let action = action.as_str().unwrap_or("");
    if action != "pet" && action != "card" {
        return Err("petAction 只支持 pet / card".into());
    }
    if !state.settings.get().pet_enabled {
        let next = state
            .settings
            .update_fields(|settings| settings.pet_enabled = true);
        crate::events::emit_settings(app, &next);
    }
    if app.get_webview_window("pet").is_none() {
        on_settings(app);
    }
    let Some(window) = app.get_webview_window("pet") else {
        return Err("宠物窗口打不开".into());
    };
    let _ = window.show();
    if action == "pet" {
        pet_it(app, state);
    } else {
        send_reaction(app, json!({ "kind": "card" }));
    }
    Ok(Value::Null)
}

#[allow(dead_code)]
fn pet_spend(state: &AppState) -> Value {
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
        let created = store.get();
        assert!(is_uuid(&created.seed));
        assert!(file.exists(), "第一次启动就把种子写下来");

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
    fn clamp_keeps_the_sprite_on_screen_and_defaults_to_bottom_center() {
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        assert_eq!(
            clamp_position(None, area),
            Position {
                x: (1920.0 - WINDOW_W) / 2.0,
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
}
