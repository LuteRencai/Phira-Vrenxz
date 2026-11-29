//! 成就系统（移植自 1.3.1 ~ 1.3.15fix 那套成绩系统）
//!
//! 逻辑、阈值、反作弊难度校验、`data/achievements.json` 的 JSON 结构全部沿用老版本，
//! 所以老玩家的进度文件直接读完就生效，不需要迁移。
//! 差别只有输出侧：老版本解锁后弹游戏内横幅，这里在弹横幅的同时把对应成就推给 Steam。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tracing::{debug, info};

// ========== 分类 / 稀有度 ==========

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Play,
    Score,
    Difficulty,
    Collection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rarity {
    Common,
    Rare,
    Epic,
    Legendary,
}

impl Rarity {
    fn color(self) -> (f32, f32, f32) {
        match self {
            Rarity::Common => (0.6, 0.6, 0.6),
            Rarity::Rare => (0.2, 0.5, 0.9),
            Rarity::Epic => (0.6, 0.3, 0.8),
            Rarity::Legendary => (1.0, 0.75, 0.2),
        }
    }
}

// ========== 成就定义 ==========

pub struct AchievementDef {
    pub id: &'static str,
    /// Steamworks 后台里的成就 API 名
    pub steam: &'static str,
    /// 1-20，对应 assets/achievements_icon/{order}.png
    pub order: u8,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub desc_zh: &'static str,
    pub desc_en: &'static str,
    pub category: Category,
    pub rarity: Rarity,
    pub target: u64,
}

macro_rules! def {
    ($id:literal, $steam:literal, $order:literal, $name_zh:literal, $name_en:literal, $desc_zh:literal, $desc_en:literal, $cat:ident, $rar:ident, $target:literal) => {
        &AchievementDef {
            id: $id,
            steam: $steam,
            order: $order,
            name_zh: $name_zh,
            name_en: $name_en,
            desc_zh: $desc_zh,
            desc_en: $desc_en,
            category: Category::$cat,
            rarity: Rarity::$rar,
            target: $target,
        }
    };
}

pub const ALL_ACHIEVEMENTS: &[&AchievementDef] = &[
    // 游玩类
    def!("first_play", "ACH_FIRST_PLAY", 16, "开门红", "Good Start", "完成第一首谱面", "Complete your first chart", Play, Common, 1),
    def!("play_10", "ACH_PLAY_10", 17, "渐入佳境", "Getting Better", "累计完成10首谱面", "Complete 10 charts total", Play, Common, 10),
    def!("play_50", "ACH_PLAY_50", 9, "乐此不疲", "Can't Stop Playing", "累计完成50首谱面", "Complete 50 charts total", Play, Rare, 50),
    def!("play_100", "ACH_PLAY_100", 4, "百曲斩", "Chart Slayer", "累计完成100首谱面", "Complete 100 charts total", Play, Epic, 100),
    // 分数类
    def!("score_a", "ACH_SCORE_A", 18, "小试牛刀", "First Steps", "任意谱面达到A级（800000分）", "Reach Rank A (800000 points) on any chart", Score, Common, 1),
    def!("score_s", "ACH_SCORE_S", 10, "技惊四座", "Impressive", "任意谱面达到S级（960000分）", "Reach Rank S (960000 points) on any chart", Score, Rare, 1),
    def!("score_phi", "ACH_SCORE_PHI", 1, "φ之境界", "Realm of φ", "任意谱面达到满分（1000000分）", "Reach full score (1000000 points) on any chart", Score, Legendary, 1),
    def!("acc_99", "ACH_ACC_99", 11, "百发百中", "Perfect Aim", "任意谱面准确率达到99%", "Reach 99% accuracy on any chart", Score, Rare, 1),
    def!("fc_1", "ACH_FC_1", 12, "一气呵成", "Flawless", "首次达成全连", "Achieve your first Full Combo", Score, Rare, 1),
    def!("fc_10", "ACH_FC_10", 5, "行云流水", "Smooth Flow", "累计10次全连", "Achieve 10 Full Combos total", Score, Epic, 10),
    // 难度类
    def!("clear_hd", "ACH_CLEAR_HD", 19, "初出茅庐", "Beginner's Luck", "完成一首HD难度谱面", "Clear an HD difficulty chart", Difficulty, Common, 1),
    def!("clear_in", "ACH_CLEAR_IN", 13, "如鱼得水", "In the Zone", "完成一首IN难度谱面", "Clear an IN difficulty chart", Difficulty, Rare, 1),
    def!("clear_at", "ACH_CLEAR_AT", 6, "登峰造极", "Peak Performer", "完成一首AT难度谱面", "Clear an AT difficulty chart", Difficulty, Epic, 1),
    def!("clear_hd_10", "ACH_CLEAR_HD_10", 14, "水滴石穿", "Persistence Pays", "完成10首HD难度谱面", "Clear 10 HD difficulty charts", Difficulty, Rare, 10),
    def!("clear_in_10", "ACH_CLEAR_IN_10", 7, "久经沙场", "Battle-Tested", "完成10首IN难度谱面", "Clear 10 IN difficulty charts", Difficulty, Epic, 10),
    def!("clear_in_25", "ACH_CLEAR_IN_25", 8, "身经百战", "Veteran", "完成25首IN难度谱面", "Clear 25 IN difficulty charts", Difficulty, Epic, 25),
    def!("clear_at_5", "ACH_CLEAR_AT_5", 2, "夜不能寐", "Sleepless Nights", "完成5首AT难度谱面", "Clear 5 AT difficulty charts", Difficulty, Legendary, 5),
    // 收藏类
    def!("fav_1", "ACH_FAV_1", 20, "心有所属", "First Favorite", "收藏第一首谱面", "Favorite your first chart", Collection, Common, 1),
    def!("fav_10", "ACH_FAV_10", 15, "满载而归", "Collector", "收藏10首谱面", "Favorite 10 charts", Collection, Rare, 10),
    def!("fav_50", "ACH_FAV_50", 3, "富可敌国", "Curator", "收藏50首谱面", "Favorite 50 charts", Collection, Legendary, 50),
];

pub fn definition(id: &str) -> Option<&'static AchievementDef> {
    ALL_ACHIEVEMENTS.iter().find(|a| a.id == id).copied()
}

// ========== 进度 & 统计 ==========

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Progress {
    pub current: u64,
    pub unlocked: bool,
    pub unlocked_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    pub total_plays: u64,
    pub best_score: u64,
    pub best_accuracy: f32,
    pub full_combos: u64,
    pub hd_clears: u64,
    pub in_clears: u64,
    pub at_clears: u64,
    pub favorites: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct AchievementData {
    stats: Stats,
    progress: HashMap<String, Progress>,
}

// ========== 难度分类（沿用老版本的反作弊区间校验） ==========

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DifficultyClass {
    Hd,
    In,
    At,
}

impl DifficultyClass {
    /// EZ 1-7 / HD 3-12 / IN 6-15 / AT 13-16.9；
    /// 标签与数值必须落在同一区间，否则视为篡改不计数。
    fn classify(level: &str, difficulty: f32) -> Option<DifficultyClass> {
        let prefix = level.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        match prefix.as_str() {
            "EZ" | "EASY" => None,
            "HD" | "HARD" => (3. ..=12.).contains(&difficulty).then_some(DifficultyClass::Hd),
            "IN" => (6. ..=15.).contains(&difficulty).then_some(DifficultyClass::In),
            "AT" => (13. ..=16.9).contains(&difficulty).then_some(DifficultyClass::At),
            _ => {
                if (1. ..=7.).contains(&difficulty) {
                    None
                } else if (3. ..=12.).contains(&difficulty) {
                    Some(DifficultyClass::Hd)
                } else if (6. ..=15.).contains(&difficulty) {
                    Some(DifficultyClass::In)
                } else if (13. ..=16.9).contains(&difficulty) {
                    Some(DifficultyClass::At)
                } else {
                    None
                }
            }
        }
    }
}

// ========== 管理器 ==========

struct Manager {
    path: PathBuf,
    data: AchievementData,
}

impl Manager {
    fn load(path: PathBuf) -> Self {
        let data = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self { path, data }
    }

    fn save(&self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_string_pretty(&self.data) {
            Ok(text) => {
                if let Err(err) = std::fs::write(&self.path, text) {
                    debug!(?err, "成就进度写入失败");
                }
            }
            Err(err) => debug!(?err, "成就进度序列化失败"),
        }
    }

    fn evaluate(def: &AchievementDef, stats: &Stats) -> u64 {
        match def.id {
            "first_play" => stats.total_plays.min(1),
            "play_10" => stats.total_plays.min(10),
            "play_50" => stats.total_plays.min(50),
            "play_100" => stats.total_plays.min(100),
            "score_a" => u64::from(stats.best_score >= 800_000),
            "score_s" => u64::from(stats.best_score >= 960_000),
            "score_phi" => u64::from(stats.best_score >= 1_000_000),
            "acc_99" => u64::from(stats.best_accuracy >= 0.99),
            "fc_1" => stats.full_combos.min(1),
            "fc_10" => stats.full_combos.min(10),
            "clear_hd" => stats.hd_clears.min(1),
            "clear_in" => stats.in_clears.min(1),
            "clear_at" => stats.at_clears.min(1),
            "clear_hd_10" => stats.hd_clears.min(10),
            "clear_in_10" => stats.in_clears.min(10),
            "clear_in_25" => stats.in_clears.min(25),
            "clear_at_5" => stats.at_clears.min(5),
            "fav_1" => stats.favorites.min(1),
            "fav_10" => stats.favorites.min(10),
            "fav_50" => stats.favorites.min(50),
            _ => 0,
        }
    }

    fn check_all_unlocks(&mut self) -> Vec<&'static AchievementDef> {
        let stats = self.data.stats.clone();
        let mut newly = Vec::new();
        for def in ALL_ACHIEVEMENTS.iter() {
            let current = Self::evaluate(def, &stats);
            let prog = self.data.progress.entry(def.id.to_string()).or_default();
            prog.current = current.max(prog.current);
            if !prog.unlocked && prog.current >= def.target {
                prog.unlocked = true;
                prog.unlocked_at = Some(chrono::Utc::now().timestamp());
                newly.push(*def);
            }
        }
        newly
    }
}

static MANAGER: OnceLock<Mutex<Manager>> = OnceLock::new();

fn manager() -> &'static Mutex<Manager> {
    MANAGER.get_or_init(|| {
        let path = crate::dir::root()
            .map(|root| PathBuf::from(root).join("achievements.json"))
            .unwrap_or_else(|_| PathBuf::from("data/achievements.json"));
        let mut mgr = Manager::load(path);
        // 老玩家可能有“条件早就满足但没解锁”的成就，加载后直接判一次
        let newly = mgr.check_all_unlocks();
        if !newly.is_empty() {
            mgr.save();
        }
        Mutex::new(mgr)
    })
}

/// 把已解锁的成就同步给 Steam（Steam 侧重复 set 是幂等的）。
/// 每次进入游戏时跑一遍，之前离线期间解锁的成就也能补上。
pub fn reconcile_steam() {
    if !crate::steam::available() {
        return;
    }
    let mgr = manager().lock().unwrap();
    let mut count = 0;
    for def in ALL_ACHIEVEMENTS.iter() {
        if mgr.data.progress.get(def.id).map(|p| p.unlocked).unwrap_or(false) {
            crate::steam::unlock(def.steam);
            count += 1;
        }
    }
    info!(count, "Steam 成就同步完成");
}

/// 解锁后：推 Steam + 弹游戏内横幅
fn publish(newly: &[&'static AchievementDef]) {
    if newly.is_empty() {
        return;
    }
    for def in newly {
        info!(id = def.id, steam = def.steam, "成就解锁");
        crate::steam::unlock(def.steam);
    }
    let best = newly.iter().max_by_key(|d| d.rarity as u8).unwrap();
    if newly.len() == 1 {
        let def = newly[0];
        prpr::scene::show_achievement_popup("🏆", None, def.name_zh.to_owned(), def.desc_zh.to_owned(), def.rarity.color());
    } else {
        let names: Vec<String> = newly.iter().map(|d| d.name_zh.to_owned()).collect();
        let joined = if names.len() <= 6 {
            names.join("、")
        } else {
            format!("{}、…", names[..6].join("、"))
        };
        prpr::scene::show_achievement_popup(
            "🎉",
            None,
            format!("获得 {} 个新成就", newly.len()),
            joined,
            best.rarity.color(),
        );
    }
}

// ========== 对外接口 ==========

/// 记录一次谱面完成。
///
/// `authority` 是联网谱面的服务端权威 `(数值难度, 等级字符串)`；本地谱面传 `None`。
pub fn record_play(
    score: u64,
    level: &str,
    difficulty: f32,
    accuracy: f32,
    full_combo: bool,
    authority: Option<(f32, String)>,
) {
    let mut mgr = manager().lock().unwrap();
    let stats = &mut mgr.data.stats;
    stats.total_plays += 1;
    stats.best_score = stats.best_score.max(score);
    stats.best_accuracy = stats.best_accuracy.max(accuracy);
    if full_combo {
        stats.full_combos += 1;
    }
    // 反作弊：联网谱面以服务端值为准
    let (auth_level, auth_difficulty) = match &authority {
        Some((d, l)) => (l.as_str(), *d),
        None => (level, difficulty),
    };
    match DifficultyClass::classify(auth_level, auth_difficulty) {
        Some(DifficultyClass::Hd) => stats.hd_clears += 1,
        Some(DifficultyClass::In) => stats.in_clears += 1,
        Some(DifficultyClass::At) => stats.at_clears += 1,
        None => {}
    }
    let newly = mgr.check_all_unlocks();
    mgr.save();
    drop(mgr);
    publish(&newly);
}

/// 收藏数量变化后调用。
pub fn set_favorites_count(count: u64) {
    let mut mgr = manager().lock().unwrap();
    if mgr.data.stats.favorites == count {
        return;
    }
    mgr.data.stats.favorites = count;
    let newly = mgr.check_all_unlocks();
    mgr.save();
    drop(mgr);
    publish(&newly);
}

/// 按当前数据重算收藏数并同步（DATA 还没初始化时直接跳过，避免 panic）。
pub fn sync_favorites() {
    #[allow(static_mut_refs)]
    if unsafe { crate::DATA.is_none() } {
        return;
    }
    set_favorites_count(crate::get_data().favorite_count());
}

/// 手动重判一次（例如成就页面打开时）
pub fn recheck() {
    let mut mgr = manager().lock().unwrap();
    let newly = mgr.check_all_unlocks();
    if !newly.is_empty() {
        mgr.save();
    }
    drop(mgr);
    publish(&newly);
}

/// 当前统计快照（调试/成就页用）
pub fn stats_snapshot() -> (u64, u64, f32, u64, u64, u64, u64, u64) {
    let mgr = manager().lock().unwrap();
    let s = &mgr.data.stats;
    (
        s.total_plays,
        s.best_score,
        s.best_accuracy,
        s.full_combos,
        s.hd_clears,
        s.in_clears,
        s.at_clears,
        s.favorites,
    )
}
