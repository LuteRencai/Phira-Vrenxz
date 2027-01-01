//! 章节选择页（主页「游玩」进入）：
//! 按 `G:\phigrosUI拆解+升级\phigros章节` 的样图 / 模板 1:1 还原。
//!
//! 版面（2560×1440 参考坐标，实测自模板与样图）：
//! - 第 0 张是「Phira」高级卡：右上无标题、底部深色横带 + AT 水印 + 真实统计 + 「课题模式 / 全部歌曲」两块白按钮；
//! - 其后是分类章节卡：本地 / 内置 / XC-SIM / 特殊 / 上架 / 未上架 / 热门，右上白色章节名、左下真实统计、右下「▷ PLAY」白按钮；
//!   点 PLAY 进谱面库并切到对应分类 tab；
//! - 所有条目排成同一横排（按官方章节选择的样式）：选中的展开卡在原地展开，它左边的章节依次收成
//!   竖条向左排到屏幕外，右边的章节从展开卡右端留缝起依次以竖条等间距（331.4）向右排到屏幕外，
//!   「+ 创建」虚线卡就是排在最后一章后面的一个条目；整排按同一斜率（x 随 y 每像素左移 0.267）斜切；
//! - 切换时整排一起滑动：退场展开图先快速淡出、入场展开图滑到位再淡入，中段就是一排等距竖条滑过；
//! - 每张卡的白色卡片位是曲绘占位：进入页面时按各自分区随机抽曲绘——本地卡抽本地谱面、
//!   内置卡抽内置谱面、特殊/上架/未上架/热门各自抽 Phira 对应线上分类的谱面曲绘（本地卡不再
//!   给所有卡片充数）；Phira 高级卡 / XC-SIM / Phigros 三张是固定曲绘；按模板遮罩
//!   （`assets/chapter_ui/*_mask.png`）合成进卡片与收起条，模板上的阴影、PLAY 按钮、
//!   高级卡底带 + AT 水印 + 两块按钮保持原样（静态素材）；封面合成全部放到后台线程做，
//!   主线程只负责贴图上传（每帧最多一张），进页面不卡顿；
//! - 左上返回块复用谱面库的 `draw_songselect_back`，右下设置块为黑斜板 + 左白斜杠 +
//!   工程原版 `assets/ui_icons/setting.png` 图标；
//! - 原始模板 PNG 只是带占位数字（1000+ / 100 / 10 / 1000）的底板：普通卡文字用 Laplace 抹掉，
//!   高级卡底带的占位数字已去掉（AT 水印按几何重绘保留，见 `tmp/chapter_ref/patch_adv_stats.py`）；
//!   章节名与底部四列统计（All / Clear / Full Combo / Phi）全部由代码按模板实测坐标动态绘制，
//!   统计是真实数据：本地 = data.charts，内置 = 内置谱面包，XC-SIM = 在线总数，
//!   上架 / 特殊 / 未上架 / 热门 = Phira 线上分类（总数 + 本地已游玩成绩的 Clear / FC / Phi），
//!   「全部谱面」= 本地自有 + 内置 + XC-SIM + 上架 + 特殊 + 未上架。
use super::{load_builtin_task, load_cover_illustration, ChapterEditorPage, ChartItem, LibraryPage, NextPage, Page, SettingsPage, SharedState};
use crate::{
    charts_view::{chart_record, draw_songselect_back, poly_path_screen, SelLayout},
    client::{recv_raw, Chart, Client},
    data::{Data, LocalChart},
    get_data,
    icons::Icons,
};
use anyhow::Result;
use image::{DynamicImage, RgbaImage};
use macroquad::prelude::*;
use nalgebra::Isometry2;
use prpr::{
    ext::{SafeTexture, ScaleType},
    scene::SimpleRecord,
    task::Task,
    ui::{button_hit, list_switch, Ui},
};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
};
use tracing::warn;

// ===== 版面几何（2560×1440 参考坐标；实测自模板 PNG）=====
/// 卡片斜边斜率：x 随 y 每像素左移量（左右边实测 -0.2678 / -0.2664）
const SLOPE: f32 = -0.267;
const CARD_TOP: f32 = 242.;
const CARD_BOTTOM: f32 = 1195.;
/// 高级（总览）卡展开时顶边左端 x
const ADV_X: f32 = 328.7;
/// 普通章节卡展开时顶边左端 x
const NORM_X: f32 = 679.4;
/// 选中卡右侧「下一张收起条」的顶边左端 x（高级卡：右端 1361 + 间距 102）
const NEXT_X: f32 = 1463.6;
/// 普通卡顶边右端 1712 + 间距 102：普通卡选中时下一张收起条要排在它的右边（不能压在卡上）
const NORM_NEXT_X: f32 = 1814.;
/// 行内相邻两张收起条的间距（顶边左端到顶边左端；样图实测 = 331.4，条宽 248.7 留 82.7 缝）
const STRIP_STEP: f32 = 331.4;
/// 选中卡顶边左端 - 左侧收起条顶边左端
const PREV_SHIFT: f32 = 331.4;
/// 收起条顶边宽度
const STRIP_W: f32 = 248.7;

// 贴图裁剪框（模板原始 2560×1440 坐标下的左上角与尺寸）
const NORMAL_TEX: (f32, f32, f32, f32) = (291., 223., 1456., 1013.);
const ADV_TEX: (f32, f32, f32, f32) = (55., 220., 1342., 1013.);
const STRIP_TEX: (f32, f32, f32, f32) = (1207., 243., 507., 954.);
const CREATE_TEX: (f32, f32, f32, f32) = (1535., 215., 550., 1009.);

// 普通卡动态内容（模板实测）
/// 章节名：右对齐锚点 x、垂直中心 y
const TITLE_RIGHT: f32 = 1636.;
const TITLE_Y: f32 = 309.5;
/// 底部四列统计的中心 x
const STAT_X: [f32; 4] = [521.5, 643.5, 760., 885.];
const STAT_NUM_Y: f32 = 1119.;
const STAT_LABEL_Y: f32 = 1145.;

// 收起条竖排标题（模板实测主轴角 -73.1°，取与卡片斜边平行的 -75.05°）
const STRIP_TITLE_CX: f32 = 1431.7;
const STRIP_TITLE_CY: f32 = 997.6;
const STRIP_TITLE_ANGLE: f32 = -1.31; // 弧度，约 -75.05°
/// 竖条标题自动缩放（参考 px）：以标题中心（STRIP_TITLE_CY）为锚点时，竖条底部到中心沿文字方向只剩约 200px，
/// 所以居中能放下的标题长度约 360px；超过就改成从条底往上排（底部锚点偏移 176px），最多能放约 860px
const STRIP_TITLE_FIT_CENTER: f32 = 360.;
const STRIP_TITLE_BOTTOM_OFFSET: f32 = 176.;
const STRIP_TITLE_FIT_BOTTOM: f32 = 860.;

// 普通卡 PLAY 按钮（模板实测）
const PLAY_XL: f32 = 1190.;
const PLAY_Y0: f32 = 1076.;
const PLAY_Y1: f32 = 1195.;
const PLAY_W: f32 = 299.5;

// 自建章节卡「编辑章节」按钮（排在 PLAY 正上方，同斜率同宽，沿用斜切白按钮样式）
const EDIT_BTN_XL: f32 = 1190.;
const EDIT_BTN_Y0: f32 = 936.;
const EDIT_BTN_Y1: f32 = 1040.;
const EDIT_BTN_W: f32 = 299.5;

// 高级卡两块白按钮（模板实测）
const ADV_BTN_XL: f32 = 715.;
const ADV_BTN_W: f32 = 438.5;
const ADV_TOP_Y0: f32 = 936.;
const ADV_TOP_Y1: f32 = 1052.;
const ADV_BOT_Y0: f32 = 1052.;
const ADV_BOT_Y1: f32 = 1172.;

// 创建卡（虚线斜条）：模板裁剪左上角 dx=0 时卡体顶边左端实测 1808
const CREATE_BODY_X: f32 = 1808.;
/// 创建卡点击区
const CREATE_XL: f32 = 1770.;
const CREATE_W: f32 = 300.;
const CREATE_Y0: f32 = 228.;
const CREATE_Y1: f32 = 1212.;

// 右下设置块（样图实测）
const SET_PLATE: [(f32, f32); 4] = [(2394., 1285.), (2560., 1285.), (2560., 1423.), (2357., 1423.)];
const SET_SLASH: [(f32, f32); 4] = [(2380., 1285.), (2392.5, 1285.), (2355.5, 1423.), (2343., 1423.)];
const SET_ICON: (f32, f32, f32, f32) = (2443., 1327., 60., 55.);

/// 普通分类章节（顺序即卡片从左到右）
struct ChapterDef {
    title: &'static str,
    /// 点 PLAY 后进入谱面库时切到的 tab 下标（对应 LibraryPage::tabs 顺序）
    lib_tab: usize,
}

const CHAPTERS: &[ChapterDef] = &[
    ChapterDef { title: "本地", lib_tab: 0 },
    ChapterDef { title: "内置", lib_tab: 1 },
    ChapterDef { title: "XC-SIM", lib_tab: 2 },
    ChapterDef { title: "特殊", lib_tab: 4 },
    ChapterDef { title: "上架", lib_tab: 3 },
    ChapterDef { title: "未上架", lib_tab: 5 },
    ChapterDef { title: "热门", lib_tab: 6 },
    ChapterDef { title: "Phigros", lib_tab: 7 },
];

// ===== 章节卡真实统计 =====
/// 高级卡底部四列统计的中心 x、数字/标签垂直中心 y（从原模板 PNG 实测）
const ADV_STAT_X: [f32; 4] = [201., 323.5, 442., 564.5];
const ADV_STAT_NUM_Y: f32 = 1098.5;
const ADV_STAT_LABEL_Y: f32 = 1125.;
/// 四列统计的固定标签（顺序：All / Clear / Full Combo / Phi）
const STAT_LABELS: [&str; 4] = ["All", "Clear", "Full Combo", "Phi"];
/// 单列统计文本最大宽度（参考坐标；超宽自动缩字号，不截断）
const STAT_MAX_W: f32 = 118.;

/// 卡片下标（= stats 下标；0 = 全部谱面高级卡，1.. = CHAPTERS 中的章节）
const IDX_ALL: usize = 0;
const IDX_LOCAL: usize = 1;
const IDX_BUILTIN: usize = 2;
const IDX_XCSIM: usize = 3;
const IDX_SPECIAL: usize = 4;
const IDX_RANKED: usize = 5;
const IDX_UNSTABLE: usize = 6;
const IDX_POPULAR: usize = 7;
const IDX_PHIGROS: usize = 8;

/// 章节卡底部四列真实统计：All（谱面数）/ Clear（通关 ≥700000）/ Full Combo（全连或满分）/ Phi（满分 1000000）。
/// 成绩口径与 `phirascore.rs` 一致。
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct StatCounts {
    all: u32,
    clear: u32,
    fc: u32,
    phi: u32,
}

impl StatCounts {
    /// 计入一张谱面的最好成绩
    fn push_record(&mut self, score: i32, full_combo: bool) {
        if score >= 700_000 {
            self.clear += 1;
        }
        if full_combo || score >= 1_000_000 {
            self.fc += 1;
        }
        if score >= 1_000_000 {
            self.phi += 1;
        }
    }
}

/// 线上分类统计（Phira 公开接口 + XC-SIM）；None = 还没取到，保留旧值 / 0
#[derive(Clone, Copy, Default)]
struct RemoteStats {
    ranked: Option<StatCounts>,
    special: Option<StatCounts>,
    unstable: Option<StatCounts>,
    popular: Option<StatCounts>,
    xcsim: Option<StatCounts>,
    phigros: Option<StatCounts>,
}

thread_local! {
    /// 上一次成功取到的线上统计：重新进章节页时先显示上次的值，拉完再更新，避免闪 0
    static REMOTE_CACHE: RefCell<RemoteStats> = const { RefCell::new(RemoteStats {
        ranked: None,
        special: None,
        unstable: None,
        popular: None,
        xcsim: None,
        phigros: None,
    }) };
}

/// LocalChart 的最好成绩（与 `charts_view::chart_record` 同口径：先谱面条目里的 record，再 local_records[local_path]）
fn local_chart_record<'a>(data: &'a Data, chart: &'a LocalChart) -> Option<&'a SimpleRecord> {
    chart.record.as_ref().or_else(|| data.local_records.get(chart.local_path.as_str()).and_then(|it| it.as_ref()))
}

/// 「本地」卡：谱面库的本地 tab 就是 data.charts 全部谱面（官方下载 + XC-SIM 下载 + 自制/导入）
fn local_stats() -> StatCounts {
    let data = get_data();
    let mut st = StatCounts {
        all: data.charts.len().min(u32::MAX as usize) as u32,
        ..Default::default()
    };
    for c in &data.charts {
        if let Some(rec) = local_chart_record(&data, c) {
            st.push_record(rec.score, rec.full_combo);
        }
    }
    st
}

/// 本地自有谱面（不走 download/ 的，即自己导入 / 自制）：只算进「全部谱面」总数，避免与线上分类重复计数
fn own_local_stats() -> StatCounts {
    let data = get_data();
    let mut st = StatCounts::default();
    for c in data.charts.iter().filter(|it| !it.local_path.starts_with("download/")) {
        st.all += 1;
        if let Some(rec) = local_chart_record(&data, c) {
            st.push_record(rec.score, rec.full_combo);
        }
    }
    st
}

/// 「内置」卡：s.charts_builtin（记录存 local_records 的 builtin:... 键）
fn builtin_stats(charts: &[ChartItem]) -> StatCounts {
    let mut st = StatCounts {
        all: charts.len().min(u32::MAX as usize) as u32,
        ..Default::default()
    };
    for c in charts {
        if let Some((score, _, fc)) = chart_record(c) {
            st.push_record(score, fc);
        }
    }
    st
}

/// 官方下载谱面（download/{id}，不含 XC-SIM）的最佳成绩：谱面 id → (最高分, 是否 FC)
fn official_download_records() -> HashMap<i32, (i32, bool)> {
    fn download_id(path: &str) -> Option<i32> {
        let rest = path.strip_prefix("download/")?;
        if rest.starts_with("xcsim_") {
            return None;
        }
        rest.parse::<i32>().ok()
    }
    fn add(map: &mut HashMap<i32, (i32, bool)>, id: i32, score: i32, fc: bool) {
        let e = map.entry(id).or_insert((score, fc));
        if score > e.0 {
            e.0 = score;
        }
        e.1 |= fc;
    }
    let data = get_data();
    let mut map = HashMap::new();
    for c in &data.charts {
        if let Some(rec) = local_chart_record(&data, c) {
            if let Some(id) = download_id(&c.local_path) {
                add(&mut map, id, rec.score, rec.full_combo);
            }
        }
    }
    for (path, rec) in data.local_records.iter() {
        if let Some(rec) = rec.as_ref() {
            if let Some(id) = download_id(path) {
                add(&mut map, id, rec.score, rec.full_combo);
            }
        }
    }
    map
}

/// XC-SIM 下载谱面（download/xcsim_{id}）的本地成绩记录
fn xcsim_download_records() -> Vec<(i32, bool)> {
    let data = get_data();
    let mut out = Vec::new();
    for c in &data.charts {
        if c.local_path.starts_with("download/xcsim_") {
            if let Some(rec) = local_chart_record(&data, c) {
                out.push((rec.score, rec.full_combo));
            }
        }
    }
    for (path, rec) in data.local_records.iter() {
        if path.starts_with("download/xcsim_") {
            if let Some(rec) = rec.as_ref() {
                if !data.charts.iter().any(|it| it.local_path == *path) {
                    out.push((rec.score, rec.full_combo));
                }
            }
        }
    }
    out
}

/// Phigros 官谱（download/pgr_{nid}）的本地成绩记录
fn phigros_download_records() -> Vec<(i32, bool)> {
    let data = get_data();
    let mut out = Vec::new();
    for c in &data.charts {
        if c.local_path.starts_with("download/pgr_") {
            if let Some(rec) = local_chart_record(&data, c) {
                out.push((rec.score, rec.full_combo));
            }
        }
    }
    for (path, rec) in data.local_records.iter() {
        if path.starts_with("download/pgr_") {
            if let Some(rec) = rec.as_ref() {
                if !data.charts.iter().any(|it| it.local_path == *path) {
                    out.push((rec.score, rec.full_combo));
                }
            }
        }
    }
    out
}

/// 线上谱面的分类（与谱面库「上架 / 特殊 / 未上架」tab 一致）
#[derive(Clone, Copy, PartialEq, Eq)]
enum OnlineCategory {
    Ranked,
    Special,
    Unstable,
}

impl OnlineCategory {
    fn of(c: &Chart) -> Self {
        if c.stable {
            if c.ranked {
                Self::Ranked
            } else {
                Self::Special
            }
        } else {
            Self::Unstable
        }
    }
}

/// Phira 线上某个分类的谱面总数（type：0 上架 / 1 特殊 / 2 未上架；查询条件与谱面库默认筛选一致）
async fn fetch_online_count(typ: &'static str) -> Result<u32> {
    let (_, count) = Client::query::<Chart>()
        .query("type", typ)
        .query("division", "regular")
        .query("rating", "0.3,1.0")
        .page(0)
        .page_num(1)
        .send()
        .await?;
    Ok(count.min(u32::MAX as u64) as u32)
}

/// 热门谱面：总数 + 全部 id（每页最多 30 条，再多服务端会报 Too many entities in one page）
async fn fetch_popular() -> Result<(u32, HashSet<i32>)> {
    const PAGE_NUM: u64 = 30;
    let mut ids = HashSet::new();
    let mut page = 0u64;
    let total = loop {
        let (charts, count) = Client::query::<Chart>()
            .suffix("/popular")
            .query("type", "-1")
            .query("division", "regular")
            .query("rating", "0.3,1.0")
            .page(page)
            .page_num(PAGE_NUM)
            .send()
            .await?;
        let got = charts.len() as u64;
        for c in &charts {
            ids.insert(c.id);
        }
        page += 1;
        if got == 0 || page * PAGE_NUM >= count || page >= 40 {
            break count;
        }
    };
    Ok((total.min(u32::MAX as u64) as u32, ids))
}

/// 拉取 Phira 线上统计（上架 / 特殊 / 未上架 / 热门）。任何一步失败都整体返回 Err，调用方保留旧值。
async fn fetch_phira_stats(recorded: HashMap<i32, (i32, bool)>) -> Result<RemoteStats> {
    let ranked_total = fetch_online_count("0").await?;
    let special_total = fetch_online_count("1").await?;
    let unstable_total = fetch_online_count("2").await?;
    let (popular_total, popular_ids) = fetch_popular().await?;

    // 有本地成绩的下载谱面：向服务端确认各自属于哪个分类
    let mut category: HashMap<i32, OnlineCategory> = HashMap::new();
    let mut ids: Vec<i32> = recorded.keys().copied().collect();
    ids.sort_unstable();
    for chunk in ids.chunks(20) {
        let ids_arg = chunk.iter().map(|it| it.to_string()).collect::<Vec<_>>().join(",");
        let resp = recv_raw(Client::get("/chart/multi-get").query(&[("ids", ids_arg.as_str())])).await?;
        let charts: Vec<Chart> = resp.json().await?;
        for c in charts {
            category.insert(c.id, OnlineCategory::of(&c));
        }
    }

    let mut ranked = StatCounts { all: ranked_total, ..Default::default() };
    let mut special = StatCounts { all: special_total, ..Default::default() };
    let mut unstable = StatCounts { all: unstable_total, ..Default::default() };
    let mut popular = StatCounts { all: popular_total, ..Default::default() };
    for (&id, &(score, fc)) in recorded.iter() {
        if let Some(cat) = category.get(&id) {
            match cat {
                OnlineCategory::Ranked => ranked.push_record(score, fc),
                OnlineCategory::Special => special.push_record(score, fc),
                OnlineCategory::Unstable => unstable.push_record(score, fc),
            }
        }
        if popular_ids.contains(&id) {
            popular.push_record(score, fc);
        }
    }
    Ok(RemoteStats {
        ranked: Some(ranked),
        special: Some(special),
        unstable: Some(unstable),
        popular: Some(popular),
        xcsim: None,
        phigros: None,
    })
}

/// 拉取 XC-SIM 在线谱面总数（未登录也能查；本地下载过的最好成绩计入 Clear / FC / Phi）
async fn fetch_xcsim_stats(recs: Vec<(i32, bool)>) -> Option<StatCounts> {
    let token = crate::xcsim::account().access_token.clone();
    match crate::xcsim::fetch_charts(token.as_deref(), None, 0, 1).await {
        Ok((_, count)) => {
            let mut st = StatCounts {
                all: count.min(u32::MAX as u64) as u32,
                ..Default::default()
            };
            for (score, fc) in recs {
                st.push_record(score, fc);
            }
            Some(st)
        }
        Err(err) => {
            warn!("chapter stats: fetch xcsim count failed: {err:#}");
            None
        }
    }
}

/// 拉取 Phigros 官谱总数（7aGiven/Phigros_Resource info 分支；本地下载过的成绩计入 Clear / FC / Phi）
async fn fetch_phigros_stats(recs: Vec<(i32, bool)>) -> Option<StatCounts> {
    match crate::phigros::fetch_songs(false).await {
        Ok(songs) => {
            let mut st = StatCounts {
                all: songs
                    .iter()
                    .map(|s| s.diffs.iter().filter(|d| d.is_some()).count() as u32)
                    .sum::<u32>(),
                ..Default::default()
            };
            for (score, fc) in recs {
                st.push_record(score, fc);
            }
            Some(st)
        }
        Err(err) => {
            warn!("chapter stats: fetch phigros songs failed: {err:#}");
            None
        }
    }
}

// ===== 贴图 =====
struct ChapterUi {
    card_normal: SafeTexture,
    card_advanced: SafeTexture,
    card_strip: SafeTexture,
    card_create: SafeTexture,
    icon_setting: SafeTexture,
}

/// 模板原始像素 + 封面替换遮罩（纯 CPU 数据，不含 GL 贴图；后台线程合成封面用，懒加载一次）
struct CoverPx {
    normal_px: RgbaImage,
    normal_mask: Vec<u8>,
    advanced_px: RgbaImage,
    advanced_mask: Vec<u8>,
    strip_px: RgbaImage,
    strip_mask: Vec<u8>,
}

/// 取内嵌加密资源包里的原始字节（Resources/ 目录构建时加密编进 exe）。
fn res_bytes(name: &str) -> &'static [u8] {
    prpr::pack::resource(name).unwrap_or(&[])
}

fn cover_px() -> &'static CoverPx {
    static PX: OnceLock<CoverPx> = OnceLock::new();
    PX.get_or_init(|| CoverPx {
        normal_px: decode_rgba(res_bytes("chapter_ui/card_normal.png")),
        normal_mask: decode_mask(res_bytes("chapter_ui/card_normal_mask.png")),
        advanced_px: decode_rgba(res_bytes("chapter_ui/card_advanced.png")),
        advanced_mask: decode_mask(res_bytes("chapter_ui/card_advanced_mask.png")),
        strip_px: decode_rgba(res_bytes("chapter_ui/card_strip.png")),
        strip_mask: decode_mask(res_bytes("chapter_ui/card_strip_mask.png")),
    })
}

thread_local! {
    static CHAPTER_UI: RefCell<Option<ChapterUi>> = const { RefCell::new(None) };
}

fn load_tex(bytes: &[u8]) -> SafeTexture {
    let img = image::load_from_memory(bytes).unwrap_or_else(|_| image::DynamicImage::new_rgba8(1, 1));
    SafeTexture::from(img)
}

fn decode_rgba(bytes: &[u8]) -> RgbaImage {
    image::load_from_memory(bytes)
        .map(|it| it.to_rgba8())
        .unwrap_or_else(|_| RgbaImage::new(1, 1))
}

fn decode_mask(bytes: &[u8]) -> Vec<u8> {
    image::load_from_memory(bytes).map(|it| it.to_luma8().into_raw()).unwrap_or_default()
}

/// 封面合成完的像素结果（展开卡 + 收起条），由后台线程产出，主线程只做贴图上传
struct CoverPixels {
    expanded: RgbaImage,
    strip: RgbaImage,
}

/// 后台线程里把曲绘合成进模板：i=0 用高级卡模板，其余用普通卡模板
fn compose_cover_pixels(i: usize, illu: DynamicImage) -> Result<CoverPixels> {
    let px = cover_px();
    let (base, mask) = if i == 0 {
        (&px.advanced_px, px.advanced_mask.as_slice())
    } else {
        (&px.normal_px, px.normal_mask.as_slice())
    };
    // 收起条曲绘做高斯模糊（模糊半径按条宽比例，和当前分辨率无关）
    let strip_blur = px.strip_px.width() as f32 * 0.028;
    Ok(CoverPixels {
        expanded: compose_cover(base, mask, &illu, 0.0),
        strip: compose_cover(&px.strip_px, &px.strip_mask, &illu, strip_blur),
    })
}

/// 裁剪掉透明留白（工程原版 setting.png 图标按实测紧凑框绘制）
fn load_trimmed(bytes: &[u8]) -> SafeTexture {
    let img = image::load_from_memory(bytes).unwrap_or_else(|_| image::DynamicImage::new_rgba8(1, 1));
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0u32, 0u32);
    let mut found = false;
    for (x, y, px) in rgba.enumerate_pixels() {
        if px[3] > 8 {
            found = true;
            if x < min_x {
                min_x = x;
            }
            if y < min_y {
                min_y = y;
            }
            if x > max_x {
                max_x = x;
            }
            if y > max_y {
                max_y = y;
            }
        }
    }
    if !found {
        return SafeTexture::from(image::DynamicImage::ImageRgba8(rgba));
    }
    let cropped = image::imageops::crop_imm(&rgba, min_x, min_y, max_x - min_x + 1, max_y - min_y + 1).to_image();
    SafeTexture::from(image::DynamicImage::ImageRgba8(cropped))
}

fn with_chapter_ui<R>(f: impl FnOnce(&ChapterUi) -> R) -> R {
    CHAPTER_UI.with(|cell| {
        let mut b = cell.borrow_mut();
        if b.is_none() {
            *b = Some(ChapterUi {
                card_normal: load_tex(res_bytes("chapter_ui/card_normal.png")),
                card_advanced: load_tex(res_bytes("chapter_ui/card_advanced.png")),
                card_strip: load_tex(res_bytes("chapter_ui/card_strip.png")),
                card_create: load_tex(res_bytes("chapter_ui/card_create.png")),
                // 工程原版图标直接复用原文件，不复制第二份
                icon_setting: load_trimmed(res_bytes("ui_icons/setting.png")),
            });
        }
        f(b.as_ref().unwrap())
    })
}

/// 等比缩放填满 + 居中裁剪（与谱面库曲绘 CropCenter 一致）；统一转 RGBA，
/// 因为 JPG / RGB PNG 等非 RGBA 曲绘不能直接 as_rgba8（否则会合成失败只剩模板白底）
fn fit_cover(img: &DynamicImage, w: u32, h: u32) -> RgbaImage {
    let (iw, ih) = (img.width().max(1), img.height().max(1));
    let scale = (w as f32 / iw as f32).max(h as f32 / ih as f32);
    let nw = ((iw as f32 * scale).ceil() as u32).max(w);
    let nh = ((ih as f32 * scale).ceil() as u32).max(h);
    let resized = img.resize_exact(nw, nh, image::imageops::FilterType::CatmullRom).to_rgba8();
    let x = (nw - w) / 2;
    let y = (nh - h) / 2;
    image::imageops::crop_imm(&resized, x, y, w, h).to_image()
}

/// 把曲绘合成进卡片模板：遮罩区（整个卡面，含边缘抗锯齿像素）= 曲绘 × 模板亮度（曲绘铺满整张卡，
/// 保留模板的暗角 / 边缘过渡）；镂空区（高级卡两块白色按钮本体）保持模板原样。
/// `blur_sigma > 0` 时先把曲绘做高斯模糊（收起条用）。
fn compose_cover(base: &RgbaImage, mask: &[u8], illu: &DynamicImage, blur_sigma: f32) -> RgbaImage {
    let (w, h) = base.dimensions();
    let mut fitted = fit_cover(illu, w, h);
    if blur_sigma > 0.0 {
        fitted = image::imageops::blur(&fitted, blur_sigma);
    }
    let src = fitted.as_raw();
    let base_raw = base.as_raw();
    let mut out = base.clone();
    // 遮罩每像素 1 字节（L 模式），模板每像素 RGBA 4 字节
    if src.len() == out.as_raw().len() && mask.len() == (w * h) as usize {
        for (i, px) in out.pixels_mut().enumerate() {
            let m = mask[i] as u32;
            if m == 0 {
                continue;
            }
            let o = i * 4;
            let lum = (base_raw[o] as u32 + base_raw[o + 1] as u32 + base_raw[o + 2] as u32) as f32 / (3. * 255.);
            let inv = 255 - m;
            let ia = src[o + 3] as f32 / 255.;
            for c in 0..3 {
                let s = src[o + c] as f32 * ia + base_raw[o + c] as f32 * (1. - ia);
                let cover = (s * lum).min(255.) as u32;
                px[c] = ((base_raw[o + c] as u32 * inv + cover * m) / 255) as u8;
            }
            // alpha 保持模板原值
        }
    }
    out
}

/// 小 xorshift* 洗牌（每次进入章节页都重新随机）
fn make_rng() -> impl FnMut() -> u64 {
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|it| it.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        ^ 0xA076_1D64_78BD_642F;
    move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

fn pick_one(pool: &[String], rng: &mut impl FnMut() -> u64) -> Option<String> {
    if pool.is_empty() {
        return None;
    }
    Some(pool[(rng() % pool.len() as u64) as usize].clone())
}

/// 固定封面（编译期内嵌：Phira 图标 / XC-SIM 指定曲绘 / Phigros 图标）：解码 + 合成都在后台线程
fn embedded_cover_task(i: usize, bytes: &'static [u8]) -> Task<Result<CoverPixels>> {
    Task::new(async move {
        let img = tokio::task::spawn_blocking(move || image::load_from_memory(bytes))
            .await?
            .map_err(|e| anyhow::anyhow!("[cover] decode embedded cover failed: {e}"))?;
        tokio::task::spawn_blocking(move || compose_cover_pixels(i, img)).await?
    })
}

/// 本地 / 内置谱面曲绘：读图、缩放、模糊、合成全在后台线程，主线程只等结果
fn local_cover_task(i: usize, path: String) -> Task<Result<CoverPixels>> {
    Task::new(async move {
        let img = load_cover_illustration(path).await?;
        tokio::task::spawn_blocking(move || compose_cover_pixels(i, img)).await?
    })
}

/// Phira 线上分区（特殊 / 上架 / 未上架 / 热门）随机一首歌的曲绘
fn remote_cover_task(i: usize, seed: u64) -> Task<Result<CoverPixels>> {
    Task::new(async move {
        let popular = i == IDX_POPULAR;
        let typ = match i {
            IDX_RANKED => "0",
            IDX_SPECIAL => "1",
            IDX_UNSTABLE => "2",
            _ => "-1",
        };
        let mut q = Client::query::<Chart>().query("type", typ).query("division", "regular").query("rating", "0.3,1.0");
        if popular {
            q = q.suffix("/popular");
        } else {
            q = q.order("-updated".to_owned());
        }
        let (charts, _) = q.page(0).page_num(30).send().await?;
        anyhow::ensure!(!charts.is_empty(), "线上分区暂无谱面");
        let chart = &charts[(seed % charts.len() as u64) as usize];
        let bytes = chart.illustration.fetch().await?;
        let img = tokio::task::spawn_blocking(move || image::load_from_memory(&bytes)).await??;
        tokio::task::spawn_blocking(move || compose_cover_pixels(i, img)).await?
    })
}

// ===== 点击动作 =====
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    /// 点收起条：把该章节切为选中
    Select(usize),
    /// 高级卡「课题模式」：进谱面库并开课题模式
    Course,
    /// 高级卡「全部歌曲」：进谱面库
    AllSongs,
    /// 普通分类卡「▷ PLAY」：进谱面库并切到对应分类 tab（参数为 library tabs 下标）
    Play(usize),
    /// 自建章节卡「▷ PLAY」：进谱面库只显示该章节的谱面（参数为 user_chapters 下标）
    PlayUser(usize),
    /// 自建章节卡「编辑章节」：打开章节编辑 / 高级设置浮层（参数为 user_chapters 下标）
    EditUser(usize),
    /// 虚线「创建」卡
    Create,
}

/// 卡片封面（随机曲绘合成贴图）
struct CoverSlot {
    /// 展开卡（高级卡 / 普通卡模板）
    expanded: SafeTexture,
    /// 收起条
    strip: SafeTexture,
}

pub struct ChapterPage {
    icons: Arc<Icons>,
    rank_icons: [SafeTexture; 8],
    /// 目标选中章节下标（0 = 高级总览卡，1.. = 普通章节）
    sel: usize,
    /// 当前动画中的选中位置
    sel_f: f32,
    last_rt: Option<f32>,
    next_page: Option<NextPage>,
    full: Rect,
    back_rect: Rect,
    settings_rect: Rect,
    /// 本帧的点击区：(动作, 顶边左端 x, y0, y1, 顶边宽) 参考坐标
    hits: Vec<(Action, f32, f32, f32, f32)>,
    /// 横向滑动切换：起点
    drag_start: Option<Vec2>,
    /// 每张卡（0 = 全部谱面，1.. = 普通分类章节）的随机曲绘封面，加载完成后填充
    covers: Vec<Option<CoverSlot>>,
    /// 封面曲绘异步加载任务（完成前用模板白卡占位；合成已放到后台线程，产出像素结果）
    cover_tasks: Vec<Option<Task<Result<CoverPixels>>>>,
    /// 本页实例随机到的曲绘路径 / 标记（Some 表示已抽过，不再重新随机）
    cover_paths: Vec<Option<String>>,
    /// 每张章节卡的真实统计（下标 = 卡片下标：0 全部谱面，1.. = CHAPTERS；见 IDX_* 常量）
    stats: Vec<StatCounts>,
    /// 线上分类统计缓存（未取到的保留旧值；新页面实例先用 REMOTE_CACHE 的旧值）
    remote: RemoteStats,
    /// Phira 线上分类（上架 / 特殊 / 未上架 / 热门）统计拉取任务
    phira_task: Option<Task<Result<RemoteStats>>>,
    /// XC-SIM 在线统计拉取任务
    xcsim_task: Option<Task<Option<StatCounts>>>,
    /// Phigros 官谱总数统计拉取任务
    phigros_task: Option<Task<Option<StatCounts>>>,
    /// 内置谱面列表加载任务（本页先于谱面库打开、s.charts_builtin 还空着时）
    builtin_task: Option<Task<Result<Vec<ChartItem>>>>,
}

/// 卡片 / 按钮平行四边形命中检测（rx, ry 为参考坐标）
fn para_hit(rx: f32, ry: f32, xl: f32, y0: f32, y1: f32, w: f32) -> bool {
    if ry < y0 || ry > y1 {
        return false;
    }
    let left = xl + SLOPE * (ry - y0);
    rx >= left && rx <= left + w
}

impl ChapterPage {
    pub fn new(icons: Arc<Icons>, rank_icons: [SafeTexture; 8]) -> Self {
        let total = 1 + CHAPTERS.len() + get_data().user_chapters.len();
        let remote = REMOTE_CACHE.with(|it| *it.borrow());
        Self {
            icons,
            rank_icons,
            sel: 0,
            sel_f: 0.,
            last_rt: None,
            next_page: None,
            full: Rect::new(-1., -1., 2., 2.),
            back_rect: Rect::new(-1., -0.25, 0.2, 0.14),
            settings_rect: Rect::new(0.8, 0.7, 0.2, 0.2),
            hits: Vec::new(),
            drag_start: None,
            covers: (0..total).map(|_| None).collect(),
            cover_tasks: (0..total).map(|_| None).collect(),
            cover_paths: (0..total).map(|_| None).collect(),
            stats: vec![StatCounts::default(); total],
            remote,
            phira_task: None,
            xcsim_task: None,
            phigros_task: None,
            builtin_task: None,
        }
    }

    /// 固定章节卡数（0 = 全部谱面高级卡，1.. = CHAPTERS）：自建章节卡从 `FIRST_USER` 开始
    const FIRST_USER: usize = 1 + CHAPTERS.len();

    /// 章节总数（0 = 全部谱面高级卡，1.. = 普通分类章节，FIRST_USER.. = 自建章节；「创建」卡下标 = total()）
    fn total(&self) -> usize {
        Self::FIRST_USER + get_data().user_chapters.len()
    }

    /// 第 i 张章节卡的标题（0 = Phira 高级卡，仅在收起条上显示；自建章节取章节名）
    fn title_of(i: usize) -> String {
        if i == 0 {
            "Phira".to_string()
        } else if let Some(it) = CHAPTERS.get(i - 1) {
            it.title.to_string()
        } else {
            get_data().user_chapters.get(i.saturating_sub(Self::FIRST_USER)).map(|it| it.name.clone()).unwrap_or_default()
        }
    }

    /// 第 i 张卡若是自建章节，返回它在 data.user_chapters 里的下标
    fn user_index(i: usize) -> Option<usize> {
        i.checked_sub(Self::FIRST_USER).filter(|&k| k < get_data().user_chapters.len())
    }

    fn expanded_x(i: usize) -> f32 {
        if i == 0 {
            ADV_X
        } else {
            NORM_X
        }
    }

    /// 整行条目的固定槽位（按参考图：所有章节竖直条排成一横排，左右两边一直排到屏幕外，选中那张原地展开）。
    /// i：0 = 全部谱面高级卡，1.. = 普通分类章节，`total()` = 行尾的「创建」虚线卡；
    /// s：当前选中的卡片下标。
    /// 排布：选中的展开卡在 expanded_x；它左边的条依次左移 STRIP_STEP，右边的条从展开卡右端
    /// （留出模板实测间距）开始依次右移 STRIP_STEP；「创建」就是排在最后一章后面的一个条目。
    fn slot_x(i: usize, s: usize) -> f32 {
        if i == s {
            Self::expanded_x(i)
        } else if i < s {
            // 左侧：紧挨展开卡的上一张在 expanded_x(s) - PREV_SHIFT，再往左每张再挪 STRIP_STEP
            Self::expanded_x(s) - PREV_SHIFT - ((s - 1 - i) as f32) * STRIP_STEP
        } else {
            // 右侧：紧挨展开卡的下一张在 next_x(s)，再往右每张挪 STRIP_STEP
            let nx = if s == 0 { NEXT_X } else { NORM_NEXT_X };
            nx + ((i - s - 1) as f32) * STRIP_STEP
        }
    }

    /// 行尾「创建」虚线卡在选中 s 时的顶边左端 x（它在行里的下标就是 total()）
    fn create_top_x(sel_f: f32, total: usize) -> f32 {
        let sel0 = (sel_f.floor() as usize).min(total - 1);
        let sel1 = (sel0 + 1).min(total - 1);
        let p = (sel_f - sel0 as f32).clamp(0., 1.);
        let a = Self::slot_x(total, sel0);
        let b = Self::slot_x(total, sel1);
        a + (b - a) * p
    }

    /// 动画态：第 i 张章节卡的 (顶边左端 x, 展开图 alpha)
    fn card_state(&self, i: usize, sel_f: f32) -> (f32, f32) {
        let total = self.total();
        let sel0 = (sel_f.floor() as usize).min(total - 1);
        let sel1 = (sel0 + 1).min(total - 1);
        let p = (sel_f - sel0 as f32).clamp(0., 1.);
        let a = Self::slot_x(i, sel0);
        let b = Self::slot_x(i, sel1);
        let x = a + (b - a) * p;
        let dist = (sel_f - i as f32).abs();
        // 展开图只在「接近完全展开」时才显示：退场卡先快速淡出（进度 0→0.35），入场卡等滑到位再淡入
        //（0.65→1）；切换中段整排都是等间距的收起条在滑动，不会出现两张展开卡叠在一起
        let transitioning = sel0 != sel1 && p > 0. && p < 1.;
        let exp_a = if !transitioning {
            if dist < 0.5 { 1. } else { 0. }
        } else {
            // incoming = 正在滑入选中的那张（self.sel 是目标），outgoing = 正在退场的那张
            let dest = self.sel;
            let incoming = if dest as f32 >= sel_f { sel1 } else { sel0 };
            let outgoing = if incoming == sel1 { sel0 } else { sel1 };
            // q：从 0（切换开始）到 1（滑到位）的进度
            let q = if incoming == sel1 { p } else { 1. - p };
            if i == outgoing {
                (1. - q / 0.35).clamp(0., 1.)
            } else if i == incoming {
                ((q - 0.65) / 0.35).clamp(0., 1.)
            } else {
                0.
            }
        };
        (x, exp_a)
    }

    /// 打开谱面库：课题模式 / 全部歌曲（本地分类）/ 指定分类 tab
    fn open_library(&mut self, target: LibTarget) -> Result<()> {
        let page = match target {
            LibTarget::Course => LibraryPage::new_course(Arc::clone(&self.icons), self.rank_icons.clone())?,
            LibTarget::All => LibraryPage::new(Arc::clone(&self.icons), self.rank_icons.clone())?,
            LibTarget::Tab(tab) => LibraryPage::new_at_tab(Arc::clone(&self.icons), self.rank_icons.clone(), tab)?,
        };
        self.next_page = Some(NextPage::Overlay(Box::new(page)));
        Ok(())
    }

    /// 给第 i 张卡用本地 / 内置谱面路径当封面
    fn assign_local_cover(&mut self, i: usize, path: String) {
        if i >= self.cover_tasks.len() {
            return;
        }
        self.cover_paths[i] = Some(path.clone());
        self.cover_tasks[i] = Some(local_cover_task(i, path));
    }

    /// 线上分区封面拉取失败（离线 / 未登录 / 网络异常）时的兜底：随机一张本地谱面曲绘，避免一直白底
    fn fallback_local_cover(&mut self, i: usize) {
        if self.cover_paths.get(i).and_then(|it| it.as_deref()).is_some_and(|it| it.starts_with("fallback")) {
            return;
        }
        let pool: Vec<String> = get_data().charts.iter().map(|it| it.local_path.clone()).collect();
        let mut rng = make_rng();
        match pick_one(&pool, &mut rng) {
            Some(path) => {
                self.cover_paths[i] = Some(format!("fallback:{path}"));
                self.cover_tasks[i] = Some(local_cover_task(i, path));
            }
            None => self.cover_paths[i] = Some("fallback:none".to_string()),
        }
    }

    /// 为每张卡抽一张"自己分区"的曲绘当封面，并启动异步加载（解码 + 合成都在后台线程）：
    /// - 固定封面：Phira 高级卡（游戏图标）、XC-SIM、Phigros；
    /// - 本地卡：只从本地谱面里随机；内置卡：只从内置谱面里随机（内置列表还没加载好就等
    ///   builtin_task 完成后在 update 里补抽）；
    /// - 特殊 / 上架 / 未上架 / 热门：各自从 Phira 对应线上分区里随机抽一首歌的曲绘。
    fn spawn_covers(&mut self, s: &mut SharedState) {
        let total = self.total();
        // 固定封面（不走随机池）
        let fixed: [(usize, &'static [u8]); 3] = [
            (IDX_ALL, res_bytes("chapter_ui/phira_cover.png")),
            (IDX_XCSIM, res_bytes("chapter_ui/xcsim_cover.png")),
            (IDX_PHIGROS, res_bytes("chapter_ui/phigros_cover.png")),
        ];
        for (i, bytes) in fixed {
            if i >= total {
                continue;
            }
            self.cover_paths[i] = Some(String::new());
            self.cover_tasks[i] = Some(embedded_cover_task(i, bytes));
        }
        let mut rng = make_rng();
        // 本地卡：本地谱面池（直接读 data.charts，不再在进页面时同步重建 charts_local）
        if IDX_LOCAL < total {
            let pool: Vec<String> = get_data().charts.iter().map(|it| it.local_path.clone()).collect();
            if let Some(path) = pick_one(&pool, &mut rng) {
                self.assign_local_cover(IDX_LOCAL, path);
            }
        }
        // 内置卡：内置谱面池
        if IDX_BUILTIN < total {
            let pool: Vec<String> = s.charts_builtin.iter().filter_map(|it| it.local_path.clone()).collect();
            if let Some(path) = pick_one(&pool, &mut rng) {
                self.assign_local_cover(IDX_BUILTIN, path);
            }
        }
        // 线上分区卡：特殊 / 上架 / 未上架 / 热门，各自分区随机
        for i in [IDX_SPECIAL, IDX_RANKED, IDX_UNSTABLE, IDX_POPULAR] {
            if i >= total {
                continue;
            }
            let seed = rng();
            self.cover_paths[i] = Some("remote".to_string());
            self.cover_tasks[i] = Some(remote_cover_task(i, seed));
        }
    }

    /// 同步重算全部卡片统计：本地 / 内置 / 全部 用真实数据实时算；线上分类用 remote 缓存值
    fn refresh_stats(&mut self, s: &mut SharedState) {
        if s.charts_builtin.is_empty() && self.builtin_task.is_none() && crate::scene::builtin_level_zip_present() {
            self.builtin_task = Some(load_builtin_task());
        }
        let total = self.total();
        if self.stats.len() != total {
            self.stats = vec![StatCounts::default(); total];
        }
        let local = local_stats();
        let own = own_local_stats();
        let builtin = builtin_stats(&s.charts_builtin);
        let remote = self.remote;
        let ranked = remote.ranked.unwrap_or_default();
        let special = remote.special.unwrap_or_default();
        let unstable = remote.unstable.unwrap_or_default();
        let popular = remote.popular.unwrap_or_default();
        let xcsim = remote.xcsim.unwrap_or_default();
        let phigros = remote.phigros.unwrap_or_default();

        // 「全部谱面」：本地自有 + 内置 + XC-SIM + 上架 + 特殊 + 未上架（热门是子集，不重复加）；
        // Clear / FC / Phi 统计本地 + 内置全部成绩记录（线上下载谱面的成绩也在本地记录里）
        let all = StatCounts {
            all: own
                .all
                .saturating_add(builtin.all)
                .saturating_add(xcsim.all)
                .saturating_add(ranked.all)
                .saturating_add(special.all)
                .saturating_add(unstable.all)
                .saturating_add(phigros.all),
            clear: local.clear.saturating_add(builtin.clear),
            fc: local.fc.saturating_add(builtin.fc),
            phi: local.phi.saturating_add(builtin.phi),
        };
        self.stats[IDX_ALL] = all;
        self.stats[IDX_LOCAL] = local;
        self.stats[IDX_BUILTIN] = builtin;
        self.stats[IDX_XCSIM] = xcsim;
        self.stats[IDX_SPECIAL] = special;
        self.stats[IDX_RANKED] = ranked;
        self.stats[IDX_UNSTABLE] = unstable;
        self.stats[IDX_POPULAR] = popular;
        self.stats[IDX_PHIGROS] = phigros;

        // 自建章节卡：统计就是它成员的本地谱面（All = 成员里还存在本地的谱面数，Clear / FC / Phi 按本地成绩）
        let data = get_data();
        for (k, ch) in data.user_chapters.iter().enumerate() {
            let i = Self::FIRST_USER + k;
            if i >= self.stats.len() {
                break;
            }
            let mut st = StatCounts::default();
            for path in &ch.charts {
                if let Some(c) = data.charts.iter().find(|it| &it.local_path == path) {
                    st.all += 1;
                    if let Some(rec) = local_chart_record(&data, c) {
                        st.push_record(rec.score, rec.full_combo);
                    }
                }
            }
            self.stats[i] = st;
        }
    }

    /// 把与卡片数量相关的数组（封面 / 任务 / 路径 / 统计）对齐到当前 `total()`（自建章节增删后调用）
    fn resize_cards(&mut self) {
        let total = self.total();
        self.covers.resize_with(total, || None);
        self.cover_tasks.resize_with(total, || None);
        self.cover_paths.resize_with(total, || None);
        self.stats.resize(total, StatCounts::default());
        self.covers.truncate(total);
        self.cover_tasks.truncate(total);
        self.cover_paths.truncate(total);
        self.stats.truncate(total);
        if self.sel >= total {
            self.sel = total - 1;
            self.sel_f = self.sel as f32;
        }
    }

    /// 给还没有封面的自建章节卡：按章节的「封面曲绘」高级设置加载封面——
/// `cover = Some(local_path)`（且该谱面还是本地存在的成员谱面）时固定用它的曲绘，
/// 否则从章节成员谱面里随机抽一张；都没了就回退模板卡面。
    /// 封面设置的指纹写进 `cover_paths[i]` 前缀（含章节名 / 成员首项 / 封面选项）：
    /// 在编辑器里改了封面、改了名，或删除章节导致下标平移后，指纹对不上就会自动重载，
    /// 不会继续沿用旧章节的封面。
    fn assign_user_covers(&mut self) {
        let data = get_data();
        for (k, ch) in data.user_chapters.iter().enumerate() {
            let i = Self::FIRST_USER + k;
            if i >= self.cover_paths.len() || i >= self.covers.len() {
                continue;
            }
            let fixed_cover = ch
                .cover
                .as_deref()
                .filter(|p| ch.charts.iter().any(|c| c == *p) && data.charts.iter().any(|c| &c.local_path == *p));
            let key = format!(
                "u|{}|{}|{}",
                ch.charts.len(),
                ch.charts.first().map(String::as_str).unwrap_or(""),
                fixed_cover.unwrap_or("random")
            );
            let tag = format!("{key}|");
            if self.cover_paths[i].as_deref().is_some_and(|it| it.starts_with(&tag)) {
                continue;
            }
            // 设置变了 / 下标平移：丢掉旧封面，重新抽 / 重新加载
            self.covers[i] = None;
            self.cover_tasks[i] = None;
            let pool: Vec<String> = ch
                .charts
                .iter()
                .filter(|p| data.charts.iter().any(|c| &c.local_path == *p))
                .cloned()
                .collect();
            let mut rng = make_rng();
            let picked = fixed_cover.map(|s| s.to_string()).or_else(|| pick_one(&pool, &mut rng));
            if let Some(path) = picked {
                self.cover_paths[i] = Some(format!("{tag}{path}"));
                self.cover_tasks[i] = Some(local_cover_task(i, path));
            } else {
                // 成员谱面全都不在本地：标记已处理，渲染时回退模板卡面
                self.cover_paths[i] = Some(format!("{tag}none"));
            }
        }
    }

    /// 发起线上统计拉取（已有任务在跑、或离线模式下不重复发）
    fn spawn_remote(&mut self) {
        if get_data().config.offline_mode {
            return;
        }
        if self.phira_task.is_none() {
            let recorded = official_download_records();
            self.phira_task = Some(Task::new(fetch_phira_stats(recorded)));
        }
        if self.xcsim_task.is_none() {
            let recs = xcsim_download_records();
            self.xcsim_task = Some(Task::new(fetch_xcsim_stats(recs)));
        }
        if self.phigros_task.is_none() {
            let recs = phigros_download_records();
            self.phigros_task = Some(Task::new(fetch_phigros_stats(recs)));
        }
    }
}

/// 点章节卡后进谱面库的目标
enum LibTarget {
    /// 课题模式
    Course,
    /// 普通谱面库（本地分类）
    All,
    /// 指定分类 tab（library tabs 下标）
    Tab(usize),
}

/// 在参考坐标矩形里铺一张贴图（dx = 水平位移）
fn draw_tex(ui: &mut Ui, lay: &SelLayout, tex: &SafeTexture, geom: (f32, f32, f32, f32), dx: f32) {
    let (ox, oy, w, h) = geom;
    let r = lay.rect_lt(ox + dx, oy, ox + dx + w, oy + h);
    ui.fill_rect(r, (**tex, r, ScaleType::Fit, WHITE));
}

/// 文本宽度超过 max_w 时按比例缩小字号（不截断）
fn fit_text_size(ui: &mut Ui, text: &str, size: f32, max_w: f32) -> f32 {
    let w = ui.text(text).size(size).measure().w;
    if w > max_w && w > 0. {
        size * max_w / w
    } else {
        size
    }
}

/// 斜切按钮（与章节卡 PLAY 按钮同斜率）：纯色平行四边形 + 居中文字
fn draw_slanted_button(
    ui: &mut Ui,
    lay: &SelLayout,
    xl: f32,
    y0: f32,
    y1: f32,
    w: f32,
    dx: f32,
    label: &str,
    bg: Color,
    fg: Color,
) {
    let l0 = xl + dx;
    let l1 = l0 + SLOPE * (y1 - y0);
    let pts = [
        (lay.lx(l0), lay.ty(y0)),
        (lay.lx(l0 + w), lay.ty(y0)),
        (lay.lx(l1 + w), lay.ty(y1)),
        (lay.lx(l1), lay.ty(y1)),
    ];
    ui.fill_path(&crate::charts_view::poly_path_screen(&pts), bg);
    let cx = l0 + w * 0.5 + SLOPE * (y1 - y0) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let sz = fit_text_size(ui, label, lay.em(40.), (w - 40.) * lay.csx);
    ui.text(label)
        .pos(lay.lx(cx), lay.ty(cy))
        .anchor(0.5, 0.5)
        .no_baseline()
        .size(sz)
        .color(fg)
        .draw();
}

/// 画一张卡底部的四列统计（大数字 + 小标签，居中于各列中心 x；超宽自动缩字号）
fn draw_stats(ui: &mut Ui, lay: &SelLayout, st: &StatCounts, xs: &[f32; 4], num_y: f32, label_y: f32, dx: f32) {
    let nums = [st.all, st.clear, st.fc, st.phi];
    let max_w = STAT_MAX_W * lay.csx;
    for k in 0..4 {
        let cx = xs[k] + dx;
        let num = nums[k].to_string();
        let nsz = fit_text_size(ui, &num, lay.em(34.), max_w);
        ui.text(num.as_str())
            .pos(lay.lx(cx), lay.ty(num_y))
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(nsz)
            .color(WHITE)
            .draw();
        let label = STAT_LABELS[k];
        let lsz = fit_text_size(ui, label, lay.em(18.), max_w);
        ui.text(label)
            .pos(lay.lx(cx), lay.ty(label_y))
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(lsz)
            .color(WHITE)
            .draw();
    }
}

impl Page for ChapterPage {
    fn label(&self) -> Cow<'static, str> {
        // 整页自带返回块，不显示框架默认标题
        "".into()
    }

    /// 主页 ↔ 章节页：黑屏过场（与主页 ↔ 谱面库一致）
    fn black_transition(&self) -> bool {
        true
    }

    fn back_button_rect(&self, _ui: &Ui) -> Option<Rect> {
        Some(self.back_rect)
    }

    fn enter(&mut self, s: &mut SharedState) -> Result<()> {
        self.next_page = None;
        self.drag_start = None;
        self.last_rt = None;
        // 自建章节可能在谱面库里刚新增：先对齐卡片数组长度
        self.resize_cards();
        // 首次进入时给每张卡随机抽封面曲绘；从谱面库返回不重新抽
        if self.cover_paths[IDX_ALL].is_none() {
            self.spawn_covers(s);
        }
        // 用最新本地成绩重算统计，并刷新线上分类（从谱面库打完歌返回时这里会刷新）
        self.refresh_stats(s);
        // 从谱面库返回时内置列表可能已经加载好了：给还没抽到封面的内置卡补一张
        if self.cover_paths.get(IDX_BUILTIN).is_some_and(|it| it.is_none()) {
            let pool: Vec<String> = s.charts_builtin.iter().filter_map(|it| it.local_path.clone()).collect();
            let mut rng = make_rng();
            if let Some(path) = pick_one(&pool, &mut rng) {
                self.assign_local_cover(IDX_BUILTIN, path);
            }
        }
        // 自建章节卡：从各自成员的本地谱面里随机抽封面
        self.assign_user_covers();
        self.spawn_remote();
        Ok(())
    }

    fn next_page(&mut self) -> NextPage {
        self.next_page.take().unwrap_or(NextPage::None)
    }

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        let dt = match self.last_rt {
            Some(t) => (s.rt - t).clamp(0., 0.05),
            None => 0.,
        };
        self.last_rt = Some(s.rt);

        // 鼠标滚轮：一格切一张（向上滚 = 前一张）
        let (_, wheel_y) = prpr::judge::take_wheel();
        if wheel_y != 0. && wheel_y.is_finite() && self.next_page.is_none() {
            let steps = wheel_y.abs().max(1.).round() as i32;
            let delta = -wheel_y.signum() as i32 * steps;
            let target = (self.sel as i32 + delta).clamp(0, self.total() as i32 - 1) as usize;
            if target != self.sel {
                self.sel = target;
                list_switch();
            }
        }

        // 选中位置平滑过渡（ease-out）
        let target = self.sel as f32;
        let d = target - self.sel_f;
        if d.abs() < 0.001 {
            self.sel_f = target;
        } else {
            let k = 1. - (-dt * 14.).exp();
            self.sel_f += d * k;
        }

        // 封面曲绘异步加载完成 → 主线程只做贴图上传（合成已在后台线程做完）
        if self.cover_tasks.iter().any(|it| it.is_some()) {
            let total = self.total();
            for i in 0..total {
                let Some(task) = &mut self.cover_tasks[i] else {
                    continue;
                };
                let Some(res) = task.take() else {
                    continue; // 还在加载
                };
                self.cover_tasks[i] = None;
                match res {
                    Ok(px) => {
                        let slot = CoverSlot {
                            expanded: SafeTexture::from(DynamicImage::ImageRgba8(px.expanded)),
                            strip: SafeTexture::from(DynamicImage::ImageRgba8(px.strip)),
                        };
                        self.covers[i] = Some(slot);
                        // 每帧最多上传一张卡的贴图（两张较大的贴图），避免进页面一次性卡一下
                        break;
                    }
                    Err(err) => {
                        warn!("chapter cover load failed: {err:#}");
                        // 线上分区封面拉取失败（离线 / 未登录 / 网络异常）→ 兜底一张本地随机曲绘
                        if matches!(i, IDX_SPECIAL | IDX_RANKED | IDX_UNSTABLE | IDX_POPULAR) && self.covers[i].is_none() {
                            self.fallback_local_cover(i);
                        }
                    }
                }
            }
        }

        // 内置谱面列表加载完成（本页先于谱面库打开时）→ 写入共享状态并重算统计
        if let Some(task) = &mut self.builtin_task {
            if let Some(res) = task.take() {
                self.builtin_task = None;
                match res {
                    Ok(charts) => {
                        s.charts_builtin = charts;
                        self.refresh_stats(s);
                        // 内置谱面列表刚加载好：给内置卡补抽一张内置谱面的随机曲绘
                        if self.cover_paths.get(IDX_BUILTIN).is_some_and(|it| it.is_none()) {
                            let pool: Vec<String> = s.charts_builtin.iter().filter_map(|it| it.local_path.clone()).collect();
                            let mut rng = make_rng();
                            if let Some(path) = pick_one(&pool, &mut rng) {
                                self.assign_local_cover(IDX_BUILTIN, path);
                            }
                        }
                    }
                    Err(err) => warn!("chapter stats: load builtin charts failed: {err:#}"),
                }
            }
        }
        // Phira 线上分类统计完成
        if let Some(task) = &mut self.phira_task {
            if let Some(res) = task.take() {
                self.phira_task = None;
                match res {
                    Ok(remote) => {
                        self.remote.ranked = remote.ranked;
                        self.remote.special = remote.special;
                        self.remote.unstable = remote.unstable;
                        self.remote.popular = remote.popular;
                        REMOTE_CACHE.with(|it| *it.borrow_mut() = self.remote);
                        self.refresh_stats(s);
                    }
                    Err(err) => warn!("chapter stats: fetch phira stats failed: {err:#}"),
                }
            }
        }
        // XC-SIM 在线统计完成
        if let Some(task) = &mut self.xcsim_task {
            if let Some(res) = task.take() {
                self.xcsim_task = None;
                if let Some(st) = res {
                    self.remote.xcsim = Some(st);
                    REMOTE_CACHE.with(|it| *it.borrow_mut() = self.remote);
                    self.refresh_stats(s);
                }
            }
        }        // Phigros 官谱总数统计完成
        if let Some(task) = &mut self.phigros_task {
            if let Some(res) = task.take() {
                self.phigros_task = None;
                if let Some(st) = res {
                    self.remote.phigros = Some(st);
                    REMOTE_CACHE.with(|it| *it.borrow_mut() = self.remote);
                    self.refresh_stats(s);
                }
            }
        }
        Ok(())
    }

    fn touch(&mut self, touch: &Touch, _s: &mut SharedState) -> Result<bool> {
        if self.next_page.is_some() {
            return Ok(true);
        }
        // 左上返回块由 MainScene 的 btn_back 接管：落在返回块上的触摸必须放行（返回 Ok(false)），
        // 否则会被本页下面的 catch-all 吞掉，返回键永远点不动
        if self.back_rect.contains(touch.position) {
            return Ok(false);
        }
        match touch.phase {
            TouchPhase::Started => {
                if self.settings_rect.contains(touch.position) {
                    button_hit();
                    self.next_page = Some(NextPage::Overlay(Box::new(SettingsPage::new(
                        self.icons.icon.clone(),
                        self.icons.lang.clone(),
                    ))));
                    return Ok(true);
                }
                let lay = SelLayout::new(self.full);
                let rx = lay.inv_x(touch.position.x);
                let ry = lay.inv_y(touch.position.y);
                let hits = self.hits.clone();
                for (act, xl, y0, y1, w) in hits {
                    if para_hit(rx, ry, xl, y0, y1, w) {
                        match act {
                            Action::Select(i) => {
                                if i != self.sel {
                                    self.sel = i;
                                    list_switch();
                                }
                            }
                            Action::Course => {
                                button_hit();
                                self.open_library(LibTarget::Course)?;
                            }
                            Action::AllSongs => {
                                button_hit();
                                self.open_library(LibTarget::All)?;
                            }
                            Action::Play(tab) => {
                                button_hit();
                                self.open_library(LibTarget::Tab(tab))?;
                            }
                            Action::PlayUser(k) => {
                                button_hit();
                                if let Some(ch) = get_data().user_chapters.get(k).cloned() {
                                    self.next_page = Some(NextPage::Overlay(Box::new(LibraryPage::new_chapter_view(
                                        Arc::clone(&self.icons),
                                        self.rank_icons.clone(),
                                        k,
                                        ch.name,
                                        ch.charts,
                                        ch.hp,
                                    )?)));
                                }
                            }
                            Action::EditUser(k) => {
                                button_hit();
                                if k < get_data().user_chapters.len() {
                                    self.next_page = Some(NextPage::Overlay(Box::new(ChapterEditorPage::new(k))));
                                }
                            }
                            Action::Create => {
                                button_hit();
                                // 虚线创建卡：进谱面库「创建章节」模式（本地 tab 多选谱面 → 输入章节名创建）
                                self.next_page = Some(NextPage::Overlay(Box::new(LibraryPage::new_create_chapter(
                                    Arc::clone(&self.icons),
                                    self.rank_icons.clone(),
                                )?)));
                            }
                        }
                        return Ok(true);
                    }
                }
                // 空白处按下：记下来，松开时按横向位移切换章节
                self.drag_start = Some(touch.position);
                Ok(true)
            }
            TouchPhase::Ended => {
                if let Some(start) = self.drag_start.take() {
                    let dx = touch.position.x - start.x;
                    let dy = touch.position.y - start.y;
                    if dx.abs() > 0.09 && dx.abs() > dy.abs() * 1.2 {
                        let max = self.total() as i32 - 1;
                        // 向左滑 = 下一张；向右滑 = 上一张
                        let target = if dx < 0. { self.sel as i32 + 1 } else { self.sel as i32 - 1 };
                        let target = target.clamp(0, max) as usize;
                        if target != self.sel {
                            self.sel = target;
                            list_switch();
                        }
                    }
                }
                Ok(true)
            }
            TouchPhase::Cancelled => {
                self.drag_start = None;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let full = ui.screen_rect();
        self.full = full;
        let lay = SelLayout::new(full);
        let total = self.total();
        let sel_f = self.sel_f;
        self.back_rect = lay.rect_lt(0., 6., 215., 161.);
        self.settings_rect = lay.rect_lt(2343., 1285., 2560., 1423.);
        let mut hits: Vec<(Action, f32, f32, f32, f32)> = Vec::new();

        let create_top_x = Self::create_top_x(sel_f, total);
        let create_dx = create_top_x - CREATE_BODY_X;
        s.render_fader(ui, |ui| {
            with_chapter_ui(|tex| {
                // ===== 1) 整排收起条 + 竖排标题（按顺序从 0 排到行尾，屏幕外的跳过）=====
                for i in 0..total {
                    let (x, exp_a) = self.card_state(i, sel_f);
                    if x < -270. || x > 2620. {
                        continue;
                    }
                    let strip_dx = x - NEXT_X;
                    let strip_tex = self.covers[i].as_ref().map(|it| &it.strip).unwrap_or(&tex.card_strip);
                    draw_tex(ui, &lay, strip_tex, STRIP_TEX, strip_dx);
                    // 竖排标题：展开图出来了就淡下去
                    let title_a = 1. - exp_a;
                    if title_a > 0.01 {
                        let cx = lay.lx(STRIP_TITLE_CX + strip_dx);
                        let cy = lay.ty(STRIP_TITLE_CY);
                        let m = Isometry2::new(nalgebra::Vector2::new(cx, cy), STRIP_TITLE_ANGLE).to_homogeneous();
                        let sz0 = lay.em(92.);
                        let title = Self::title_of(i);
                        // 标题长度自适应：短标题保持居中不动；超过居中容量就自动缩字号并从条底往上排，
                        // 缩到能放进整个竖条为止（不再靠 max_width 截断/溢出）
                        let w0 = ui.text(title.as_str()).size(sz0).measure().w;
                        let (sz, pos_x, anchor_x) = if w0 <= STRIP_TITLE_FIT_CENTER * lay.csx {
                            (sz0, 0., 0.5)
                        } else {
                            (
                                crate::charts_view::fit_text_size(ui, &title, sz0, STRIP_TITLE_FIT_BOTTOM * lay.csx),
                                -(STRIP_TITLE_BOTTOM_OFFSET * lay.csx),
                                0.,
                            )
                        };
                        ui.alpha(title_a, |ui| {
                            ui.with(m, |ui| {
                                ui.text(title.as_str())
                                    .pos(pos_x, 0.)
                                    .anchor(anchor_x, 0.5)
                                    .no_baseline()
                                    .size(sz)
                                    .color(WHITE)
                                    .draw();
                            });
                        });
                    }
                }

                // ===== 2) 行尾「创建」虚线卡（排在所有章节条后面）=====
                let create_visible = create_top_x > -350. && create_top_x < 2620.;
                if create_visible {
                    draw_tex(ui, &lay, &tex.card_create, CREATE_TEX, create_dx);
                }

                // ===== 3) 展开卡（0 = 全部谱面高级卡，1.. = 普通分类章节；最后画，保证压在最上层）=====
                for i in 0..total {
                    let (x, exp_a) = self.card_state(i, sel_f);
                    if exp_a <= 0.01 || x < -1100. || x > 2950. {
                        continue;
                    }
                    ui.alpha(exp_a, |ui| {
                        if i == 0 {
                            // 全部谱面高级卡：模板 + 曲绘封面（底部横带 + AT 水印 + 两块按钮是模板原样，
                            // 横带上的占位数字已从模板素材去掉，这里按模板实测坐标绘制真实统计）
                            let dx = x - ADV_X;
                            let card_tex = self.covers[0].as_ref().map(|it| &it.expanded).unwrap_or(&tex.card_advanced);
                            draw_tex(ui, &lay, card_tex, ADV_TEX, dx);
                            let st = self.stats.get(IDX_ALL).copied().unwrap_or_default();
                            draw_stats(ui, &lay, &st, &ADV_STAT_X, ADV_STAT_NUM_Y, ADV_STAT_LABEL_Y, dx);
                        } else {
                            let dx = x - NORM_X;
                            let card_tex = self.covers[i].as_ref().map(|it| &it.expanded).unwrap_or(&tex.card_normal);
                            draw_tex(ui, &lay, card_tex, NORMAL_TEX, dx);
                            // 章节名（右上白色；右对齐，长了自动缩字号，不截断）
                            let title = Self::title_of(i);
                            let sz = crate::charts_view::fit_text_size(ui, &title, lay.em(58.), 700. * lay.csx);
                            ui.text(title.as_str())
                                .pos(lay.lx(TITLE_RIGHT + dx), lay.ty(TITLE_Y))
                                .anchor(1., 0.5)
                                .no_baseline()
                                .size(sz)
                                .color(WHITE)
                                .draw();
                            // 底部四列真实统计：数字 + 小标签
                            let st = self.stats.get(i).copied().unwrap_or_default();
                            draw_stats(ui, &lay, &st, &STAT_X, STAT_NUM_Y, STAT_LABEL_Y, dx);
                            // 自建章节卡：简介（标题下方）+「编辑章节」按钮（创建后仍可改名 / 换封面 / 调高级设置）
                            if let Some(k) = Self::user_index(i) {
                                let data = get_data();
                                if let Some(ch) = data.user_chapters.get(k) {
                                    if !ch.desc.trim().is_empty() {
                                        let desc = ch.desc.trim();
                                        let dsz = crate::charts_view::fit_text_size(ui, desc, lay.em(30.), 700. * lay.csx);
                                        ui.text(desc)
                                            .pos(lay.lx(TITLE_RIGHT + dx), lay.ty(TITLE_Y + 62.))
                                            .anchor(1., 0.5)
                                            .no_baseline()
                                            .size(dsz)
                                            .color(Color::new(1., 1., 1., 0.8))
                                            .draw();
                                    }
                                    draw_slanted_button(
                                        ui,
                                        &lay,
                                        EDIT_BTN_XL,
                                        EDIT_BTN_Y0,
                                        EDIT_BTN_Y1,
                                        EDIT_BTN_W,
                                        dx,
                                        "编辑章节",
                                        WHITE,
                                        Color::new(0.08, 0.08, 0.1, 1.),
                                    );
                                }
                            }
                        }
                    });
                }

                // ===== 4) 点击区 =====
                for i in 0..total {
                    let (x, exp_a) = self.card_state(i, sel_f);
                    if x < -270. || x > 2620. {
                        continue;
                    }
                    // 展开图过半按展开卡算，否则按收起条算
                    if exp_a >= 0.5 {
                        if i == 0 {
                            let dx = x - ADV_X;
                            hits.push((Action::Course, ADV_BTN_XL + dx, ADV_TOP_Y0, ADV_TOP_Y1, ADV_BTN_W));
                            let bot_xl = ADV_BTN_XL + SLOPE * (ADV_BOT_Y0 - ADV_TOP_Y0);
                            hits.push((Action::AllSongs, bot_xl + dx, ADV_BOT_Y0, ADV_BOT_Y1, ADV_BTN_W));
                        } else {
                            let dx = x - NORM_X;
                            if let Some(k) = Self::user_index(i) {
                                hits.push((Action::PlayUser(k), PLAY_XL + dx, PLAY_Y0, PLAY_Y1, PLAY_W));
                                hits.push((Action::EditUser(k), EDIT_BTN_XL + dx, EDIT_BTN_Y0, EDIT_BTN_Y1, EDIT_BTN_W));
                            } else {
                                hits.push((Action::Play(CHAPTERS[i - 1].lib_tab), PLAY_XL + dx, PLAY_Y0, PLAY_Y1, PLAY_W));
                            }
                        }
                    } else {
                        hits.push((Action::Select(i), x, CARD_TOP, CARD_BOTTOM, STRIP_W));
                    }
                }
                if create_visible {
                    hits.push((Action::Create, CREATE_XL + create_dx, CREATE_Y0, CREATE_Y1, CREATE_W));
                }

                // ===== 5) 左上返回块（复用谱面库样式；点击由 MainScene 的返回键接管）=====
                draw_songselect_back(ui, self.back_rect);

                // ===== 6) 右下设置块：黑斜板 + 左白斜杠 + 原版 sliders 图标 =====
                let mut pts = [(0f32, 0f32); 4];
                for (k, p) in SET_PLATE.iter().enumerate() {
                    pts[k] = (lay.lx(p.0), lay.ty(p.1));
                }
                ui.fill_path(&poly_path_screen(&pts), Color::new(0., 0., 0., 1.));
                for (k, p) in SET_SLASH.iter().enumerate() {
                    pts[k] = (lay.lx(p.0), lay.ty(p.1));
                }
                ui.fill_path(&poly_path_screen(&pts), WHITE);
                let (ix, iy, iw, ih) = SET_ICON;
                let ir = lay.rect_lt(ix, iy, ix + iw, iy + ih);
                ui.fill_rect(ir, (*tex.icon_setting, ir, ScaleType::Fit, WHITE));
            });
        });

        self.hits = hits;
        Ok(())
    }
}