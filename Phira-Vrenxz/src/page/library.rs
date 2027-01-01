prpr_l10n::tl_file!("library");

use super::{ChallengePage, ChapterEditorPage, FavoritesPage, HP_MAX_OPTIONS, NextPage, Page, SettingsPage, SharedState};
use crate::{
    charts_view::{ChartDisplayItem, ChartsView, SelLayout, NEED_UPDATE},
    client::{recv_raw, Chart, ChartRef, ChartRefChartInfo, Client, Collection, CollectionUpdate, LocalCollection, UserManager},
    dir, get_data, get_data_mut,
    data::BriefChartInfo,
    icons::Icons,
    page::{favorites::FAV_PAGE_RESULT, load_builtin_task, ChartItem, ChartType, Illustration},
    popup::Popup,
    rate::RateDialog,
    save_data,
    scene::{check_read_tos_and_policy, compress_folder, confirm_dialog, fs_from_path, ChartOrder, Downloading, JUST_LOADED_TOS, OfficialVideos, SongScene, SongTool},
    tabs::{Tabs, TitleFn},
    tags::TagsDialog,
};
use anyhow::{anyhow, Error, Result};
use chrono::{DateTime, Utc};
use inputbox::InputBox;
#[cfg(target_os = "android")]
use jni::{jni_sig, jni_str, objects::JObject, refs::Global, vm::JavaVM, EnvUnowned};
use macroquad::prelude::*;
use prpr::{
    ext::{poll_future, semi_black, semi_white, JoinToString, LocalTask, RectExt, SafeTexture, ScaleType},
    fs::{self},
    info::ChartInfo,
    scene::{request_file, request_input, return_input, show_error, show_message, take_input, GameScene, HpLoseCondition, NextScene, SimpleRecord},
    task::Task,
    ui::{button_hit, play_sound, DRectButton, Dialog, RectButton, Ui},
};
use serde::{Deserialize, Serialize};
use std::{
    any::Any,
    borrow::Cow,
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufWriter, Cursor, Write},
    mem,
    ops::Deref,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc, Mutex,
    },
};
use tap::Tap;
use uuid::Uuid;

pub static FAV_UPDATED: AtomicBool = AtomicBool::new(false);
pub static CHOOSE_COVER: AtomicBool = AtomicBool::new(false);

thread_local! {
    pub static CHOSEN_COVER: RefCell<Option<Result<i32, String>>> = const { RefCell::new(None) };
}

const PAGE_NUM: u64 = 28;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChartListType {
    Local,
    Builtin,
    XCSim,
    LocalServer,
    Ranked,
    Special,
    Unstable,
    Popular,
    Phigros,
}

/// 排行榜（/record/list15）单条记录里用到的字段。
#[derive(Deserialize)]
struct LdbRankEntry {
    rank: u32,
    player: LdbRankPlayer,
}

#[derive(Deserialize)]
struct LdbRankPlayer {
    id: i32,
}

/// PV服 GET /chart/list 返回的单条记录。
#[derive(Deserialize)]
struct LocSrvChart {
    id: i32,
    file: Option<String>,
    #[serde(rename = "uploaderName")]
    uploader_name: Option<String>,
}

struct ChartList {
    ty: ChartListType,
    view: ChartsView,
}
impl ChartList {
    fn new(ty: ChartListType, icons: Arc<Icons>, rank_icons: [SafeTexture; 8]) -> Self {
        let mut view = ChartsView::new(icons, rank_icons);
        view.can_refresh = ty != ChartListType::Local;
        Self { ty, view }
    }
}

struct CreateFavorite {
    name: String,
    charts: Vec<ChartRef>,
}

struct ManageFavorite {
    uuid: Uuid,
    charts: Vec<ChartRef>,
    add: bool,
}

type OnlineTaskResult = (Vec<ChartDisplayItem>, Vec<Chart>, u64);
type OnlineTask = Task<Result<OnlineTaskResult>>;

/// 自建章节视图（标题 = 章节名，只列出该章节成员的谱面；谱面只读，不可编辑/排序/删除）
struct ChapterView {
    /// 在 `data.user_chapters` 里的下标（点顶部章节名打开编辑器时用）
    k: usize,
    name: String,
    charts: HashSet<String>,
    /// 章节高级设置：HP 血量限制（只在本局开局时套用，不改写谱面自己的数据）
    hp: prpr::config::HpMode,
}

pub struct LibraryPage {
    tabs: Tabs<ChartList>,

    current_page: u64,
    online_total_page: u64,
    prev_page_btn: DRectButton,
    next_page_btn: DRectButton,

    online_task: Option<OnlineTask>,
    remote_charts: Option<Vec<Chart>>,
    builtin_task: Option<Task<Result<Vec<ChartItem>>>>,
    /// 本次进入谱面库是否已经发起过内置谱面加载（懒加载防失败时每帧重试）
    builtin_attempted: bool,
    xcsim_task: Option<Task<Result<(Vec<ChartDisplayItem>, u64)>>>,
    xcsim_login_task: Option<Task<Result<(i32, String, String)>>>,
    xcsim_charts: Option<Vec<crate::xcsim::XCSimChart>>,
    xcsim_login_step: u8,
    xcsim_login_username: String,
    xcsim_login_btn: DRectButton,
    loc_srv_task: Option<Task<Result<(Vec<ChartDisplayItem>, u64)>>>,
    phigros_task: Option<Task<Result<(Vec<ChartDisplayItem>, u64)>>>,
    /// Phigros 栏：底部难度条当前选中的难度槽（0=EZ,1=HD,2=IN,3=AT；没有该难度的曲目自动退到最高难度）
    pgr_diff: usize,
    /// Phigros 栏：哪首曲目当前切入隐藏 SP 难度（只有 Message 有；切别的难度槽会退出 SP）
    pgr_sp_song: Option<String>,
    /// Phigros 栏难度切换动画（色块滑动 + 数字滚动 + 颜色过渡，按官方录屏）
    pgr_diff_anim: Option<PgrDiffAnim>,
    /// Phigros 栏底部难度条四个槽位的点击热区（render 时更新，touch 时用）
    pgr_slot_rects: [Rect; 4],
    /// 难度条下方「异象」开关的点击热区（render 时更新，touch 时用）
    anomaly_btn_rect: Rect,

    icons: Arc<Icons>,
    rank_icons: [SafeTexture; 8],

    import_btn: DRectButton,

    search_btn: DRectButton,
    search_rect: Rect,
    search_str: String,
    search_active: bool,
    search_selected: bool,
    search_backspace_hold: f32,
    search_clr_btn: RectButton,

    order_btn: DRectButton,
    /// 顶部工具栏「随机」（随机抽一首）
    random_btn: DRectButton,
    /// 顶部工具栏「设置」（打开设置浮层）
    settings_btn: DRectButton,
    order_menu: Popup,
    order_menu_options: Vec<ChartOrder>,
    need_show_order_menu: bool,
    current_order: ChartOrder,
    order_meta_menu: Popup,
    need_show_order_meta_menu: bool,

    order_rev: bool,

    filter_btn: DRectButton,
    tags: TagsDialog,
    tags_last_show: bool,
    rating: RateDialog,
    rating_last_show: bool,
    filter_show_tag: bool,

    modify_btn: DRectButton,
    show_modify_dialog: bool,
    modify_aspect: String,
    modify_force_aspect: bool,
    modify_new_speed: bool,
    modify_attach_ui: bool,
    modify_close_btn: DRectButton,
    modify_aspect_btn: DRectButton,
    modify_force_btn: DRectButton,
    modify_speed_btn: DRectButton,
    modify_attach_btn: DRectButton,

    fav_btn: DRectButton,

    current_fav_index: Option<usize>,
    sync_fav_task: Option<Task<Result<Option<Collection>>>>,
    force_sync_to_cloud: Arc<AtomicBool>,

    multi_operation_btn: DRectButton,
    multi_operation_menu: Popup,
    multi_operation_options: Vec<&'static str>,
    need_show_multi_operation_menu: bool,

    manage_fav_menu: Popup,
    manage_fav_menu_options: Vec<(Uuid, bool)>,
    need_show_manage_fav_menu: bool,
    manage_fav_task: Option<Task<Result<(Collection, bool)>>>,
    manage_fav_pre_task: Option<Task<Result<ManageFavorite>>>,
    #[allow(clippy::type_complexity)]
    refresh_local_fav_task: Option<Task<Result<(Uuid, Vec<ChartRef>)>>>,

    multi_select_btn: DRectButton,
    multi_select_menu: Popup,
    need_show_multi_select_menu: bool,

    multi_select_cancel_btn: DRectButton,
    delete_multi: Arc<AtomicBool>,
    multi_create_fav_task: Option<Task<Result<CreateFavorite>>>,

    /// 「创建章节」模式：从章节页虚线创建卡进来，本地 tab 多选谱面，点操作按钮输入章节名创建
    creating_chapter: bool,
    /// 自建章节视图（标题 = 章节名，只列出该章节成员的谱面；谱面只读）
    chapter_filter: Option<ChapterView>,

    next_page: Option<NextPage>,
    next_page_task: LocalTask<Result<NextPage>>,

    export_paths: Option<Vec<String>>,
    export_task: Option<mpsc::Receiver<Result<()>>>,
    export_progress: Arc<AtomicU32>,
    export_total: usize,

    // 课题选谱：与谱面库一体（顶部「课题模式」条进入/退出，右侧课题面板里加入 3 首后开始）
    course_tab_btn: DRectButton,
    course_undo_btn: DRectButton,
    course_add_btn: DRectButton,
    course_play_btn: DRectButton,
    course_hp_btn: DRectButton,
    course_hp_val_btn: DRectButton,
    course_hp_cond_btn: DRectButton,
    course_hp_on: bool,
    course_hp_idx: usize,
    course_hp_lose: HpLoseCondition,
    course_selection: Option<Vec<ChartRef>>,
    challenge_launcher: Option<ChallengePage>,

    batch_download_queue: Option<Vec<(BriefChartInfo, Chart)>>,
    batch_download_current: Option<Downloading>,
    batch_download_progress: Arc<AtomicU32>,
    batch_download_total: usize,
    batch_download_current_name: Arc<Mutex<String>>,

    // ===== 整页新版界面（示例_phira）=====
    /// 右上 song.rs 工具栏：…（操作菜单）
    tool_menu_btn: DRectButton,
    /// 右上 song.rs 工具栏：☆（收藏切换）
    tool_fav_btn: DRectButton,
    /// 右上 song.rs 工具栏：🔧（Mods 侧栏）
    tool_mod_btn: DRectButton,
    /// 右上 song.rs 工具栏：ⓘ（谱面信息侧栏）
    info_btn: DRectButton,
    /// 搜索框右侧的分类名（可点击展开分类菜单）
    tab_title_btn: RectButton,
    tab_menu: Popup,
    need_show_tab_menu: bool,
    edit_btn: DRectButton,
    back_rect: Rect,
    chrome_rects: Vec<Rect>,
    /// 选中项的排行榜名次缓存：(谱面 id, 名次；None = 未上榜/拉取失败/加载中)
    ldb_rank: Option<(i32, Option<u32>)>,
    ldb_task: Option<Task<Result<Vec<LdbRankEntry>>>>,
    ldb_task_id: Option<i32>,

    // ===== 融合详情（内嵌 song.rs）：工具栏 / 开始 都在本页内原地完成，不再跳到单独的 SongScene =====
    /// 当前选中谱面的内嵌详情状态（侧栏 / 菜单 / 编辑保存 / 收藏切换都复用 song.rs 的实现）
    song_overlay: Option<SongScene>,
    /// song_overlay 对应的谱面标识（选中项变了就丢掉重建）
    song_overlay_key: Option<String>,
    /// 右上「…」按钮最近一帧的矩形（菜单弹窗的锚点）
    tool_menu_rect: Rect,
    /// 开始游玩：谱面加载任务（先进官方加载页再加载：任务只把加载页构造出来，重活都在加载页里做）
    play_task: LocalTask<Result<NextScene>>,
    /// 本页要交给场景栈的下一个场景（开始游玩 / 浮层里跳转主页 / 等）
    pending_scene: Option<NextScene>,
    /// 最近一次从本页开打（或从浮层菜单启动）的谱面：结算结果回来时要写 Steam / 成就 / 偏移
    last_played: Option<LastPlayed>,
    /// 在线谱面点「开始」后的自动下载流程：0 = 无；1 = 等内嵌详情把线上谱面实体拉回来再发起下载；2 = 下载中（等结果）
    pending_download: u8,
    /// 正在自动下载的谱面标识（用户换歌 / 换 tab 就放弃这次下载）
    pending_download_key: Option<String>,
    /// Phigros 官方解锁 / 首次游玩演出视频：开始前若还没下载完，从官网资源站下载
    official_video_task: Option<Task<Result<()>>>,
    official_video_key: Option<String>,
    /// 下载失败后本次开打跳过演出（避免失败后反复重试）
    official_video_skip: Option<String>,
    /// Desultory Signals 过场里玩家亲自选了难度：选完后用该难度重新开打并跳过过场一次
    official_ds_skip_once: Option<usize>,
    /// 从过场 Pop 回来时，等 enter() 清完上一轮状态后再自动开打（不能在 on_result 里直接起 play_task，
    /// 因为场景栈紧接着会调 enter() 把 play_task / pending_scene 清空）
    pending_ds_launch: Option<usize>,
    /// PPSR v2 等插件在「选中谱面」时输出的难度分析面板（谱面库也按 song.rs 一样托管它）
    ppsr_task: LocalTask<Result<crate::plugins::SelectedOutput>>,
    /// 当前已发起分析的谱面标识（选中项变化时清掉并重新分析）
    ppsr_key: Option<String>,
    ppsr_panel: crate::plugins::PpsrPanelState,
    ppsr_toggle: DRectButton,
    ppsr_collapsed: bool,
    /// 当前选中曲目已触发过预下载的 key（切歌时按需后台预下载对应演出视频）
    last_official_prefetch: Option<String>,
    /// 选谱页背景的穹顶特效（与主页同一套：半圆黑场 + TriGrid + 飘动粒子）
    backdrop: crate::splash_ui::Backdrop,
    /// 离线渲染序幕的「干净谱面库」模式：隐藏图片里指定的顶部修改栏、本地/课题切换条、导入按钮、搜索框
    pub(crate) render_clean: bool,
}

/// Phigros 难度切换动画（按官方录屏实测时长）：色块滑动 ≈0.16s，数字滚动 ≈0.24s，均 ease-out
const PGR_DIFF_SLIDE: f32 = 0.16;
const PGR_DIFF_ROLL: f32 = 0.24;

/// Phigros 栏底部难度条切换动画：彩色块从 from 槽滑到 to 槽，数字从 roll_from 滚到 roll_to
#[derive(Clone)]
struct PgrDiffAnim {
    song: String,
    from: usize,
    to: usize,
    start: f32,
    roll_from: f32,
    roll_to: f32,
}

/// 最近一次开打的谱面信息：融合页不再经过独立 song.rs，结算/调偏移 Pop 回来时靠它补回原本 song.rs on_result 的行为
#[derive(Clone)]
struct LastPlayed {
    name: String,
    level: String,
    difficulty: f32,
    /// 谱面在 charts/ 下的目录（`:` / `builtin:` 的包里谱面为 None）
    local_path: Option<String>,
    chart_type: ChartType,
}

impl LibraryPage {
    pub fn new(icons: Arc<Icons>, rank_icons: [SafeTexture; 8]) -> Result<Self> {        NEED_UPDATE.store(true, Ordering::Relaxed);
        // 后台预热 Phigros 曲目表（启动就开始拉取或读缓存，进 Phigros 栏时不用再等）
        crate::phigros::warmup();
        let icon_star = icons.star.clone();
        let new_list = |ty| ChartList::new(ty, Arc::clone(&icons), rank_icons.clone());
        Ok(Self {
            tabs: Tabs::new([
                (new_list(ChartListType::Local), || tl!("local")),
                (new_list(ChartListType::Builtin), || tl!("builtin")),
                (new_list(ChartListType::XCSim), || "XC-SIM".into()),
                (new_list(ChartListType::Ranked), || ttl!("chart-ranked")),
                (new_list(ChartListType::Special), || ttl!("chart-special")),
                (new_list(ChartListType::Unstable), || ttl!("chart-unstable")),
                (new_list(ChartListType::Popular), || tl!("popular")),
                (new_list(ChartListType::Phigros), || "Phigros".into()),
            ] as [(ChartList, TitleFn); 8]),

            current_page: 0,
            online_total_page: 0,
            prev_page_btn: DRectButton::new(),
            next_page_btn: DRectButton::new(),

            online_task: None,
        remote_charts: None,
        builtin_task: None,
        builtin_attempted: false,
        xcsim_task: None,
        xcsim_login_task: None,
        xcsim_charts: None,
        xcsim_login_step: 0,
        xcsim_login_username: String::new(),
        xcsim_login_btn: DRectButton::new(),
        loc_srv_task: None,
        phigros_task: None,
        pgr_diff: 2,
        pgr_sp_song: None,
        pgr_diff_anim: None,
        pgr_slot_rects: [Rect::new(0., 0., 0., 0.); 4],
        anomaly_btn_rect: Rect::new(0., 0., 0., 0.),

            icons,
            rank_icons,

            import_btn: DRectButton::new(),

            search_btn: DRectButton::new(),
            search_rect: Rect::new(0.35, 0.86, 0.53, 0.09),
            search_str: String::new(),
            search_active: false,
            search_selected: false,
            search_backspace_hold: 0.,
            search_clr_btn: RectButton::new(),

            order_btn: DRectButton::new(),
            random_btn: DRectButton::new(),
            settings_btn: DRectButton::new(),
            order_menu: Popup::new().with_size(0.5),
            order_menu_options: Vec::new(),
            need_show_order_menu: false,
            current_order: ChartOrder::Default,
            order_meta_menu: Popup::new().with_size(0.5),
            need_show_order_meta_menu: false,

            order_rev: true,

            filter_btn: DRectButton::new(),
            tags: TagsDialog::new(true).tap_mut(|it| it.perms = get_data().me.as_ref().map(|it| it.perms()).unwrap_or_default()),
            tags_last_show: false,
            rating: RateDialog::new(icon_star, true).tap_mut(|it| {
                it.rate.score = 3;
                it.rate_upper.as_mut().unwrap().score = 10;
            }),
            rating_last_show: false,
            filter_show_tag: true,

            modify_btn: DRectButton::new(),
            show_modify_dialog: false,
            modify_aspect: "1.77778".to_string(),
            modify_force_aspect: false,
            modify_new_speed: false,
            modify_attach_ui: false,
            modify_close_btn: DRectButton::new(),
            modify_aspect_btn: DRectButton::new(),
            modify_force_btn: DRectButton::new(),
            modify_speed_btn: DRectButton::new(),
            modify_attach_btn: DRectButton::new(),

            fav_btn: DRectButton::new(),
            current_fav_index: None,
            sync_fav_task: None,
            force_sync_to_cloud: Arc::default(),

            multi_operation_btn: DRectButton::new(),
            multi_operation_menu: Popup::new().with_size(0.5),
            multi_operation_options: Vec::new(),
            need_show_multi_operation_menu: false,

            manage_fav_menu: Popup::new().with_size(0.5).tap_mut(|it| it.set_auto_dismiss(false)),
            manage_fav_menu_options: Vec::new(),
            need_show_manage_fav_menu: false,
            manage_fav_task: None,
            manage_fav_pre_task: None,
            refresh_local_fav_task: None,

            multi_select_btn: DRectButton::new(),
            multi_select_menu: Popup::new()
                .with_size(0.5)
                .with_options(vec![tl!("multi-select-all").into_owned(), tl!("multi-select-invert").into_owned()]),
            need_show_multi_select_menu: false,

            multi_select_cancel_btn: DRectButton::new(),
            delete_multi: Arc::default(),
            multi_create_fav_task: None,

            creating_chapter: false,
            chapter_filter: None,

            next_page: None,
            next_page_task: None,

            export_paths: None,
            export_task: None,
            export_progress: Arc::default(),
            export_total: 0,

            course_tab_btn: DRectButton::new(),
            course_undo_btn: DRectButton::new(),
            course_add_btn: DRectButton::new(),
            course_play_btn: DRectButton::new(),
            course_hp_btn: DRectButton::new(),
            course_hp_val_btn: DRectButton::new(),
            course_hp_cond_btn: DRectButton::new(),
            course_hp_on: true,
            course_hp_idx: 3,
            course_hp_lose: HpLoseCondition::BadOrMiss,
            course_selection: None,
            challenge_launcher: None,

            batch_download_queue: None,
            batch_download_current: None,
            batch_download_progress: Arc::default(),
            batch_download_total: 0,
            batch_download_current_name: Arc::default(),

            tool_menu_btn: DRectButton::new(),
            tool_fav_btn: DRectButton::new(),
            tool_mod_btn: DRectButton::new(),
            info_btn: DRectButton::new(),
            tab_title_btn: RectButton::new(),
            tab_menu: Popup::new(),
            need_show_tab_menu: false,
            edit_btn: DRectButton::new(),
            back_rect: Rect::new(-1., -0.25, 0.2, 0.14),
            chrome_rects: Vec::new(),
            ldb_rank: None,
            ldb_task: None,
            ldb_task_id: None,
            song_overlay: None,
            song_overlay_key: None,
            tool_menu_rect: Rect::new(0., 0., 0., 0.),
            play_task: None,
            pending_scene: None,
            last_played: None,
            pending_download: 0,
            pending_download_key: None,
            official_video_task: None,
            official_video_key: None,
            official_video_skip: None,
            official_ds_skip_once: None,
            pending_ds_launch: None,
            ppsr_task: None,
            ppsr_key: None,
            ppsr_panel: crate::plugins::PpsrPanelState::default(),
            ppsr_toggle: DRectButton::new(),
            ppsr_collapsed: false,
            last_official_prefetch: None,
            backdrop: crate::splash_ui::Backdrop::new(),
            render_clean: false,
        })
    }

    /// 离线渲染用：直接把单个谱面塞进本地列表，供渲染序幕绘制谱面库；
    /// 不跑 update，只调用 render，所以不会触发网络/本地扫描。
    pub(crate) fn prepare_render_preview(&mut self, info: ChartInfo, illustration: SafeTexture, background: SafeTexture) {
        self.tabs.goto(0., 0);
        let mut illu = Illustration::from_done(illustration);
        *illu.blurred.lock().unwrap() = Some(background);
        illu.load_time = 0.0;
        let item = ChartItem {
            info: BriefChartInfo::from(info),
            local_path: None,
            illu,
            chart_type: ChartType::Imported,
            level_author: None,
            xcsim_preview_url: None,
            xcsim_illustration_url: None,
        };
        let view = &mut self.tabs.selected_mut().view;
        view.set(0., vec![ChartDisplayItem::new(Some(item), None)]);
        self.render_clean = true;
    }

    /// 以「躲避噪域」状态打开谱面库（小游戏入口用）：
    /// 点任意谱面直接用噪域模式开打，不经过选歌页。
    pub fn new_noise_zone(icons: Arc<Icons>, rank_icons: [SafeTexture; 8]) -> Result<Self> {
        let mut page = Self::new(icons, rank_icons)?;
        for list in page.tabs.iter_mut() {
            list.view.noise_zone_mode = true;
        }
        Ok(page)
    }

    /// 以课题模式打开谱面库（章节页高级卡「课题模式」入口）。
    pub fn new_course(icons: Arc<Icons>, rank_icons: [SafeTexture; 8]) -> Result<Self> {
        let mut page = Self::new(icons, rank_icons)?;
        page.enter_course_state();
        Ok(page)
    }

    /// 以指定分类 tab 打开谱面库（章节页各分类卡「 PLAY」入口）：
    /// 0 本地 / 1 内置 / 2 XC-SIM / 3 上架 / 4 特殊 / 5 未上架 / 6 热门。
    pub fn new_at_tab(icons: Arc<Icons>, rank_icons: [SafeTexture; 8], tab: usize) -> Result<Self> {
        let mut page = Self::new(icons, rank_icons)?;
        page.tabs.goto(0., tab.min(7));
        Ok(page)
    }

    /// 章节页「创建章节」虚线卡入口：本地 tab + 直接进多选态，选好谱面后点右上操作按钮输入章节名
    pub fn new_create_chapter(icons: Arc<Icons>, rank_icons: [SafeTexture; 8]) -> Result<Self> {
        let mut page = Self::new(icons, rank_icons)?;
        page.creating_chapter = true;
        page.tabs.goto(0., 0);
        page.tabs.selected_mut().view.multi_select = Some(Vec::new());
        show_message("勾选要放进章节的谱面，再点右上角操作按钮输入章节名").ok();
        Ok(page)
    }

    /// 打开自建章节：本地 tab 只列出该章节成员的谱面，顶部标题显示章节名（只读视图，谱面不可修改）
    pub fn new_chapter_view(
        icons: Arc<Icons>,
        rank_icons: [SafeTexture; 8],
        k: usize,
        name: String,
        charts: Vec<String>,
        hp: prpr::config::HpMode,
    ) -> Result<Self> {
        let mut page = Self::new(icons, rank_icons)?;
        page.chapter_filter = Some(ChapterView {
            k,
            name,
            charts: charts.into_iter().collect(),
            hp,
        });
        Ok(page)
    }

    /// 进入课题态（与谱面库一体：不跳页，不切多选；列表仍是普通单选 + 试听）。
    fn enter_course_state(&mut self) {
        self.finish_search();
        self.course_selection = Some(Vec::new());
        for list in self.tabs.iter_mut() {
            list.view.multi_select = None;
            list.view.selection_limit = None;
            list.view.course_mode = true;
        }
        self.multi_operation_btn.invalidate();
        self.multi_select_btn.invalidate();
        self.multi_select_cancel_btn.invalidate();
        self.course_undo_btn.invalidate();
        self.course_add_btn.invalidate();
        self.course_play_btn.invalidate();
        self.course_hp_btn.invalidate();
        self.course_hp_val_btn.invalidate();
        self.course_hp_cond_btn.invalidate();
    }

    /// 退出课题态，恢复谱面库普通显示。
    fn exit_course(&mut self) {
        self.course_selection = None;
        for list in self.tabs.iter_mut() {
            list.view.course_mode = false;
            list.view.multi_select = None;
            list.view.selection_limit = None;
        }
        self.course_tab_btn.invalidate();
        self.course_undo_btn.invalidate();
        self.course_add_btn.invalidate();
        self.course_play_btn.invalidate();
        self.course_hp_btn.invalidate();
        self.course_hp_val_btn.invalidate();
        self.course_hp_cond_btn.invalidate();
    }

    /// 点 ✓：把当前选中的谱面加入课题（最多 3 首）。
    fn add_course_chart(&mut self) {
        let Some(sel) = self.course_selection.as_ref() else {
            return;
        };
        if sel.len() >= 3 {
            show_message(crate::tr!("课题模式最多选择三首曲目，请先用 UNDO 取消")).warn();
            return;
        }
        let Some(chart) = self.tabs.selected().view.selected_chart() else {
            return;
        };
        let r = chart.to_bare_ref();
        let downloadable = chart.local_path.is_some()
            || r.find_local_path().ok().flatten().is_some()
            || r.path.starts_with("builtin:");
        if !downloadable {
            show_message(crate::tr!("请先下载此谱面，再加入课题")).warn();
            return;
        }
        if sel.contains(&r) {
            show_message(crate::tr!("这首曲目已经在课题里了")).warn();
            return;
        }
        self.course_selection.as_mut().unwrap().push(r);
        button_hit();
        self.course_add_btn.invalidate();
    }

    /// 课题槽位里第 idx 首谱面的整数等级文本（找不到返回 None）。
    fn course_slot_level(&self, idx: usize) -> Option<String> {
        let r = self.course_selection.as_ref()?.get(idx)?;
        for list in self.tabs.iter() {
            if let Some(items) = &list.view.charts {
                for it in items.iter().filter_map(|it| it.chart.as_ref()) {
                    if &it.to_bare_ref() == r {
                        return Some(crate::charts_view::format_chart_level(&it.info.level, it.info.difficulty));
                    }
                }
            }
        }
        None
    }

    /// 课题槽位里第 idx 首谱面的曲绘缩略图（找不到/还没加载好返回 None）。
    fn course_slot_texture(&self, idx: usize) -> Option<SafeTexture> {
        let r = self.course_selection.as_ref()?.get(idx)?;
        for list in self.tabs.iter() {
            if let Some(items) = &list.view.charts {
                for it in items.iter().filter_map(|it| it.chart.as_ref()) {
                    if &it.to_bare_ref() == r {
                        it.illu.notify();
                        let tex = it.illu.texture.1.clone();
                        return Some(tex);
                    }
                }
            }
        }
        None
    }

    /// 把课题多选结果解析成谱面条目（必须全部已在本地，否则给出提示并放弃）。
    fn take_course_charts(&mut self, s: &SharedState) -> Option<Vec<ChartItem>> {
        let selection = self.course_selection.clone()?;
        let mut charts = Vec::with_capacity(selection.len());
        for chart_ref in &selection {
            // 内置谱面没有磁盘目录（find_local_path 返回 None），它的 local_path 就是引用里的路径
            let path = chart_ref
                .find_local_path()
                .ok()
                .flatten()
                .map(|it| it.into_owned())
                .or_else(|| chart_ref.path.starts_with("builtin:").then(|| chart_ref.path.clone()));
            let Some(path) = path else {
                show_message(crate::tr!("请先下载此谱面，再加入课题")).warn();
                return None;
            };
            let mut item = s
                .charts_local
                .iter()
                .find(|it| it.local_path.as_deref() == Some(path.as_ref()))
                .cloned();
            if item.is_none() {
                'search: for list in self.tabs.iter_mut() {
                    if let Some(items) = &list.view.charts {
                        for it in items.iter().filter_map(|it| it.chart.as_ref()) {
                            if it.local_path.as_deref() == Some(path.as_ref()) || &it.to_bare_ref() == chart_ref {
                                item = Some(it.clone());
                                break 'search;
                            }
                        }
                    }
                }
            }
            let Some(item) = item.filter(|it| it.local_path.is_some()) else {
                show_message(crate::tr!("缺少课题谱面，请先下载或导入")).warn();
                return None;
            };
            charts.push(item);
        }
        Some(charts)
    }

    /// 点「开始游玩」：把已选谱面按顺序预填进课题页（数量不限，至少 3 首）。
    fn start_course(&mut self, s: &SharedState) -> Result<()> {
        let len = self.course_selection.as_ref().map(|it| it.len()).unwrap_or(0);
        if len < 3 {
            show_message(crate::tr!("至少选择三首曲目后开始游玩")).warn();
            return Ok(());
        }
        let Some(charts) = self.take_course_charts(s) else {
            return Ok(());
        };
        // 课题页左侧选谱列表同时给本地谱面和内置谱面，不然内置谱面在课题页里根本看不到
        let mut all = s.charts_local.clone();
        all.extend(s.charts_builtin.iter().cloned());
        let mut page = ChallengePage::new_with_selection(Arc::clone(&self.icons), all, charts)?;
        page.set_hp(self.course_hp_on, self.course_hp_idx, self.course_hp_lose);
        page.start_now();
        self.exit_course();
        self.challenge_launcher = Some(page);
        Ok(())
    }
}

impl LibraryPage {
    /// 选中谱面的稳定标识（用来判断内嵌详情浮层是不是还对应当前选中项）
    fn chart_key(chart: &ChartItem) -> String {
        if let Some(path) = &chart.local_path {
            format!("L:{path}")
        } else if let Some(id) = chart.info.id {
            format!("I:{id}")
        } else {
            format!("N:{}", chart.info.name)
        }
    }

    /// 选中谱面在本地 charts/ 目录里的路径（本地谱面直接用，线上谱面看是否已下载到 download/）
    fn resolve_local_path(chart: &ChartItem) -> Result<Option<String>> {
        if let Some(path) = &chart.local_path {
            return Ok(Some(path.clone()));
        }
        let Some(id) = chart.info.id else { return Ok(None) };
        let _ = id;
        let Some(path) = chart.remote_local_path() else { return Ok(None) };
        if Path::new(&format!("{}/{path}", dir::charts()?)).exists() {
            Ok(Some(path))
        } else {
            Ok(None)
        }
    }

    /// 谱面级的 Mods / HP 设置（和 song.rs 详情页读写的是同一份数据）；
    /// 若当前在自建章节视图里、且章节高级设置开了 HP 血量限制，则本局强制套用章节的 HP 档位
    /// （只在开局传参生效，不写回谱面的 LocalChart::hp）
    fn chart_mods_hp(&self, chart: &ChartItem) -> (prpr::config::Mods, prpr::config::HpMode) {
        let (mods, mut hp) = chart
            .local_path
            .as_deref()
            .and_then(|path| get_data().charts.iter().find(|it| it.local_path == path).map(|it| (it.mods, it.hp)))
            .unwrap_or_default();
        if let Some(cv) = &self.chapter_filter {
            if cv.hp != prpr::config::HpMode::Off {
                hp = cv.hp;
            }
        }
        (mods, hp)
    }

    /// 右上工具栏图标（… / ☆ / ✎ / ⓘ / 🔧）：在本页内原位完成 song.rs 详情页的对应行为
    fn open_song_tool(&mut self, tool: SongTool, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        let rt = s.rt;
        // 多选（课题选谱 / 多选操作）时工具栏不参与，免得在选卡片时误开详情浮层
        if self.tabs.selected().view.multi_select.is_some() {
            return Ok(());
        }
        let Some(chart) = self.tabs.selected().view.selected_chart().cloned() else { return Ok(()); };
        let key = Self::chart_key(&chart);
        if self.song_overlay_key.as_deref() != Some(key.as_str()) {
            self.song_overlay = None;
            self.song_overlay_key = None;
        }
        let raw_local = Self::resolve_local_path(&chart)?;
        // 内置 / 旧式包内谱面（`:` / `builtin:` 前缀）：song.rs 里它们没有 ☆ 收藏和 ✎ 编辑
        let bundled = raw_local.as_deref().is_some_and(|p| p.starts_with(':') || p.starts_with("builtin:"));
        if tool == SongTool::Fav && bundled {
            return Ok(());
        }
        // 自建章节视图里的谱面只读锁定：不允许进入「编辑谱面信息 / 修改 Mods」（章节里的谱面不能修改）
        if self.chapter_filter.is_some() && matches!(tool, SongTool::Edit | SongTool::Mods) {
            show_message("章节内谱面不可修改").warn();
            return Ok(());
        }
        // ✎ / 🔧 需要磁盘上的谱面目录；线上谱面还没下载就先提示（song.rs 里这两个按钮也是禁用态）
        if matches!(tool, SongTool::Edit | SongTool::Mods) {
            if raw_local.is_none() || bundled {
                show_message("请先下载此谱面").warn();
                return Ok(());
            }
        }
        let local_path = raw_local.filter(|p| !p.starts_with(':') && !p.starts_with("builtin:"));
        if self.song_overlay.is_none() {
            let (mods, hp) = self.chart_mods_hp(&chart);
            let mut scene = SongScene::new(chart.clone(), local_path.clone(), self.icons.clone(), self.rank_icons.clone(), mods, hp);
            scene.embed_init();
            self.song_overlay = Some(scene);
            self.song_overlay_key = Some(key.clone());
        }
        // 浮层里打开的谱面记一份：菜单里的练习 / 调偏移 / 揭晓 / 解锁也是从这个浮层启动的，
        // 它们打完 Pop 回来时 on_result 要靠这份信息补 Steam/成就/offset 的写入
        self.last_played = Some(LastPlayed {
            name: chart.info.name.clone(),
            level: chart.info.level.clone(),
            difficulty: chart.info.difficulty,
            local_path: local_path.clone(),
            chart_type: chart.chart_type,
        });
        if let Some(scene) = &mut self.song_overlay {
            scene.embed_tool(tool, t, rt)?;
        }
        Ok(())
    }

    /// 「开始」：直接以当前选中谱面进入游戏（不再拐进单独的 song.rs 详情页）
    /// `with_sound`：是否播开始按钮的 play 音效（点按钮那次播；自动下载完接着开打时不再重复播）
    fn start_game(&mut self, s: &mut SharedState, with_sound: bool) -> Result<()> {
        if self.play_task.is_some() || self.pending_scene.is_some() || self.pending_download > 0 || self.official_video_task.is_some() {
            return Ok(());
        }
        let t = s.t;
        let Some(chart) = self.tabs.selected().view.selected_chart().cloned() else { return Ok(()); };
        // 开始按钮音效：和 song.rs 详情页的播放键一样播 play 音效（不是普通点击声）
        if with_sound {
            play_sound();
        }
        let Some(path) = Self::resolve_local_path(&chart)? else {
            // 线上谱面还没下载：走 song.rs 详情页「开始」同款的下载流程，下完自动开打
            let key = Self::chart_key(&chart);
            if self.song_overlay_key.as_deref() != Some(key.as_str()) {
                self.song_overlay = None;
                self.song_overlay_key = None;
            }
            if self.song_overlay.is_none() {
                let (mods, hp) = self.chart_mods_hp(&chart);
                let mut scene = SongScene::new(chart.clone(), None, self.icons.clone(), self.rank_icons.clone(), mods, hp);
                scene.embed_init();
                self.song_overlay = Some(scene);
                self.song_overlay_key = Some(key.clone());
            }
            self.pending_download = 1;
            self.pending_download_key = Some(key);
            // 停掉试听：下载遮罩期间轮盘冻结，别让试听音乐一直在底下响
            for list in self.tabs.iter_mut() {
                list.view.stop_preview();
            }
            self.finish_search();
            return Ok(());
        };
        let (mods, hp) = self.chart_mods_hp(&chart);
        let is_xcsim = chart.chart_type == ChartType::XCSim;
        let id = chart.info.id;
        // Phigros 官谱：打开「异象」且该曲有官方解锁 / 首次游玩演出时，准备本地视频资源（没有才从官网下载）
        let pgr_key = if chart.chart_type == ChartType::Phigros {
            chart.info.id.and_then(crate::phigros::lookup)
        } else {
            None
        };
        let official_enabled = cfg!(feature = "video")
            && chart.chart_type == ChartType::Phigros
            && get_data().config.official_effects;
        let is_ds_scene = official_enabled && pgr_key.as_ref().is_some_and(|k| k.id == crate::phigros::DS_SONG_ID);
        let skip_ds_here = is_ds_scene && pgr_key.as_ref().is_some_and(|k| self.official_ds_skip_once == Some(k.diff));
        let chart_key_now = Self::chart_key(&chart);
        let official_blocked = self.official_video_skip.as_deref() == Some(chart_key_now.as_str());
        let mut official_videos: Option<OfficialVideos> = None;
        if official_enabled && !skip_ds_here && !official_blocked {
            if is_ds_scene {
                // Desultory Signals 交互过场：需要开场、难度选择、四段难度演出全部就绪
                let ids = crate::phigros::desultory_video_ids();
                if crate::phigros::official_videos_ready(&ids) {
                    self.official_video_skip = None;
                    let paths: Vec<Option<std::path::PathBuf>> = ids
                        .iter()
                        .map(|id| crate::phigros::official_video_path(id))
                        .collect();
                    if let [Some(intro), Some(select), Some(e0), Some(e1), Some(e2), Some(e3)] = paths.as_slice() {
                        official_videos = Some(OfficialVideos::Desultory {
                            intro: intro.clone(),
                            select: select.clone(),
                            diffs: [e0.clone(), e1.clone(), e2.clone(), e3.clone()],
                        });
                    }
                } else {
                    if self.official_video_task.is_none() {
                        let ids_s: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
                        self.official_video_task = Some(Task::new(async move {
                            crate::phigros::ensure_official_videos(&ids_s).await
                        }));
                        self.official_video_key = Some(chart_key_now);
                        for list in self.tabs.iter_mut() {
                            list.view.stop_preview();
                        }
                        self.finish_search();
                    }
                    return Ok(());
                }
            } else if let Some(k) = pgr_key.as_ref() {
                let official_ids = crate::phigros::official_video_ids(&k.id, k.diff);
                if !official_ids.is_empty() {
                    if crate::phigros::official_videos_ready(&official_ids) {
                        self.official_video_skip = None;
                        let mut paths = Vec::with_capacity(official_ids.len());
                        for id in &official_ids {
                            if let Some(p) = crate::phigros::official_video_path(id) {
                                paths.push(p);
                            }
                        }
                        if paths.len() == official_ids.len() {
                            official_videos = Some(OfficialVideos::Playlist(paths));
                        }
                    } else {
                        if self.official_video_task.is_none() {
                            let ids: Vec<String> = official_ids.iter().map(|s| (*s).to_owned()).collect();
                            self.official_video_task = Some(Task::new(async move {
                                crate::phigros::ensure_official_videos(&ids).await
                            }));
                            self.official_video_key = Some(chart_key_now);
                            for list in self.tabs.iter_mut() {
                                list.view.stop_preview();
                            }
                            self.finish_search();
                        }
                        return Ok(());
                    }
                }
            }
        }
        let (is_unlock, record) = {
            let data = get_data();
            let local = chart.local_path.as_deref().and_then(|p| data.charts.iter().find(|it| it.local_path == p));
            let is_unlock = local.is_some_and(|it| it.info.has_unlock && !it.played_unlock);
            let record = local
                .and_then(|it| it.record.clone())
                .or_else(|| data.local_records.get(path.as_str()).cloned().flatten());
            (is_unlock, record)
        };
        // 记下本局谱面信息（结算 Pop 回来时 on_result 用来写 Steam / 成就）
        self.last_played = Some(LastPlayed {
            name: chart.info.name.clone(),
            level: chart.info.level.clone(),
            difficulty: chart.info.difficulty,
            local_path: Some(path.clone()).filter(|p| !p.starts_with(':') && !p.starts_with("builtin:")),
            chart_type: chart.chart_type,
        });
        // 关掉详情浮层和试听，然后直接开打
        for list in self.tabs.iter_mut() {
            list.view.stop_preview();
        }
        self.song_overlay = None;
        self.song_overlay_key = None;
        self.finish_search();
        // 先进官方加载页再加载：加载页首帧用选谱页已经解好的模糊曲绘 + 曲绘占位，
        // 曲绘解码 / 谱面加载都在加载页里异步做（不再在选谱页上等加载 + 自己播滑入过场）
        let preload = self.tabs.selected().view.preload_art();
        self.play_task = SongScene::launch_loading_first(
            id,
            &path,
            mods,
            hp,
            record,
            is_unlock,
            is_xcsim,
            preload,
            official_videos,
        )?;
        if skip_ds_here {
            self.official_ds_skip_once = None;
        }
        Ok(())
    }

    /// 把「调整延迟」测出来的偏移写回谱面（对应独立 song.rs on_result 里 Option<f32> 分支）
    fn apply_offset_result(&mut self, offset: Option<f32>) -> Result<()> {
        let Some(offset) = offset else { return Ok(()); };
        let Some(meta) = self.last_played.take() else { return Ok(()); };
        let Some(path) = meta.local_path else { return Ok(()); };
        let dir = format!("{}/{}", dir::charts()?, path.replace(':', "_"));
        if !Path::new(&dir).exists() {
            std::fs::create_dir_all(&dir)?;
        }
        let dir = prpr::dir::Dir::new(dir)?;
        if meta.chart_type == ChartType::Integrated {
            dir.create("offset")?.write_all(&offset.to_be_bytes())?;
        } else {
            let mut info: ChartInfo = serde_yaml::from_reader(&dir.open("info.yml")?)?;
            info.offset = offset;
            dir.create("info.yml")?.write_all(serde_yaml::to_string(&info)?.as_bytes())?;
            let thumb = super::thumbnail_path(&path)?;
            if thumb.exists() {
                std::fs::remove_file(thumb)?;
            }
        }
        show_message("延迟偏移已保存").ok();
        crate::charts_view::NEED_UPDATE.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// 当前选中谱面的本地最佳成绩：(分数, ACC, 是否 FC)
    fn selected_record(&self) -> Option<(i32, f32, bool)> {
        let chart = self.tabs.selected().view.selected_chart()?;
        let data = get_data();
        if let Some(path) = &chart.local_path {
            if let Some(local) = data.charts.iter().find(|c| &c.local_path == path) {
                if let Some(rec) = &local.record {
                    return Some((rec.score, rec.accuracy, rec.full_combo));
                }
            }
            if let Some(rec) = data.local_records.get(path.as_str()).and_then(|it| it.as_ref()) {
                return Some((rec.score, rec.accuracy, rec.full_combo));
            }
        }
        if let Some(id) = chart.info.id {
            if let Some(local) = data.charts.iter().find(|c| c.info.id == Some(id)) {
                if let Some(rec) = &local.record {
                    return Some((rec.score, rec.accuracy, rec.full_combo));
                }
            }
            // 已下载但不在 data.charts 里按 id 能查到的谱面（Phigros 官谱落在 charts/download/pgr_{id}）：
            // 先按本地路径找 LocalChart 条目，再兜底 local_records
            if let Some(path) = chart.remote_local_path() {
                if let Some(local) = data.charts.iter().find(|c| c.local_path == path) {
                    if let Some(rec) = &local.record {
                        return Some((rec.score, rec.accuracy, rec.full_combo));
                    }
                }
                if let Some(rec) = data.local_records.get(path.as_str()).and_then(|it| it.as_ref()) {
                    return Some((rec.score, rec.accuracy, rec.full_combo));
                }
            }
        }
        None
    }

    /// Phigros 栏：把列表里每一项都换成它在 `self.pgr_diff` 槽位下的难度（没有该难度退到最高难度）
    fn pgr_apply_diff_to_list(&mut self) {
        let diff = self.pgr_diff;
        let Some(songs) = crate::phigros::cached_songs() else { return };
        let Some(charts) = self.tabs.selected_mut().view.charts.as_mut() else { return };
        for item in charts.iter_mut() {
            let Some(chart) = item.chart.as_mut() else { continue };
            if chart.chart_type != ChartType::Phigros {
                continue;
            }
            let Some(nid) = chart.info.id else { continue };
            let Some(ck) = crate::phigros::lookup(nid) else { continue };
            let Some(song) = songs.iter().find(|s| s.id == ck.id) else { continue };
            let eff = if self.pgr_sp_song.as_deref() == Some(song.id.as_str())
                && song.diffs.get(4).and_then(|d| *d).is_some()
            {
                4
            } else {
                crate::phigros::effective_diff(&song.diffs, diff)
            };
            let key = song.key(eff);
            chart.info.id = Some(crate::phigros::num_id(&song.id, eff));
            chart.info.level = key.level();
            chart.info.name = key.name;
            chart.info.difficulty = key.diff_val;
            chart.info.charter = key.charter;
            chart.info.composer = key.composer;
            chart.info.illustrator = key.illustrator;
        }
    }

    /// Phigros 栏：点底部难度条某个槽位 → 当前选中曲目切到这个难度（官方录屏里的操作方式）
    fn pgr_switch_diff(&mut self, target: usize, t: f32) {
        if target >= 4 {
            return;
        }
        let Some(songs) = crate::phigros::cached_songs() else { return };
        let Some(chart) = self.tabs.selected().view.selected_chart() else { return };
        if chart.chart_type != ChartType::Phigros {
            return;
        }
        let Some(nid) = chart.info.id else { return };
        let Some(ck) = crate::phigros::lookup(nid) else { return };
        let Some(song) = songs.iter().find(|s| s.id == ck.id) else { return };
        // 曲目没有这个难度（比如没 AT 的曲子点 AT）：不响应
        if song.diffs.get(target).cloned().flatten().is_none() {
            return;
        }
        let cur_diff = ck.diff;
        if target == cur_diff {
            return;
        }
        // 数字滚动：旧难度的定数 → 新难度的定数（取整数，与列表/难度条显示口径一致）
        let new_key = song.key(target);
        let roll_to = crate::charts_view::parse_level_number(&new_key.level()).unwrap_or(new_key.diff_val).trunc().max(0.);
        // 从隐藏 SP 切回普通难度时没有定数可滚，直接落位
        let roll_from = if cur_diff >= 4 {
            roll_to
        } else {
            crate::charts_view::parse_level_number(&chart.info.level).unwrap_or(chart.info.difficulty).trunc().max(0.)
        };
        let anim_from = if cur_diff >= 4 { 3 } else { cur_diff };
        self.pgr_sp_song = None;
        self.pgr_diff = target;
        self.pgr_apply_diff_to_list();
        // 切难度后顺手把新难度的谱面 JSON 也预取好（点「开始」直接命中缓存，下载只剩写盘）
        crate::phigros::prefetch(&[(song.id.clone(), target)]);
        self.pgr_diff_anim = Some(PgrDiffAnim {
            song: song.id.clone(),
            from: anim_from,
            to: target,
            start: t,
            roll_from,
            roll_to,
        });
    }

    /// Phigros 栏：长按谱面信息难度块满 1 秒，选中曲目进入隐藏 SP 难度（目前只有 Message）。
    fn pgr_enter_sp(&mut self, song_id: &str, _t: f32) {
        if self.tabs.selected().ty != ChartListType::Phigros {
            return;
        }
        let Some(chart) = self.tabs.selected().view.selected_chart() else { return };
        if chart.chart_type != ChartType::Phigros {
            return;
        }
        let Some(ck) = chart.info.id.and_then(crate::phigros::lookup) else { return };
        if ck.id != song_id || ck.diff >= 4 {
            return;
        }
        let Some(songs) = crate::phigros::cached_songs() else { return };
        let Some(song) = songs.iter().find(|s| s.id == song_id) else { return };
        if song.diffs.get(4).and_then(|d| *d).is_none() {
            return;
        }
        self.pgr_sp_song = Some(song.id.clone());
        self.pgr_diff_anim = None;
        self.pgr_apply_diff_to_list();
        crate::phigros::prefetch(&[(song.id.clone(), 4)]);
    }

    /// 当前选中项是线上谱面时，拉一次自己的排行榜名次（只拉一次，缓存进 ldb_rank）
    fn request_ldb_rank(&mut self) {
        if self.ldb_task.is_some() {
            return;
        }
        if matches!(self.tabs.selected().ty, ChartListType::XCSim | ChartListType::LocalServer) {
            return;
        }
        let Some(id) = self.tabs.selected().view.selected_chart().and_then(|it| it.info.id) else {
            return;
        };
        if self.ldb_rank.as_ref().is_some_and(|(cid, _)| *cid == id) {
            return;
        }
        {
            let data = get_data();
            if data.config.offline_mode || data.me.is_none() {
                return;
            }
        }
        self.ldb_rank = Some((id, None));
        self.ldb_task_id = Some(id);
        self.ldb_task = Some(Task::new(async move {
            let req = Client::get(format!("/record/list15/{id}"));
            Ok(recv_raw(req.query(&[("std", false)])).await?.json().await?)
        }));
    }

    /// 谱面库同样当作 song.rs 托管 PPSR v2 等插件的「选中谱面」分析：
    /// 选中项变化时重新提交分析，分析完成把结果发布到插件运行时，供浮动难度面板绘制。
    fn update_ppsr_analysis(&mut self) {
        if let Some(task) = self.ppsr_task.as_mut() {
            if let Some(result) = poll_future(task.as_mut()) {
                self.ppsr_task = None;
                match result {
                    Ok(output) => { crate::plugins::publish_selected(output); }
                    Err(err) => { warn!("PPSR analysis failed: {err:?}"); }
                }
            }
        }
        if !crate::plugins::chart_selected_needed() {
            if self.ppsr_key.is_some() {
                self.ppsr_key = None;
                self.ppsr_task = None;
                crate::plugins::clear_chart_selected_reports();
            }
            return;
        }
        let chart = self.tabs.selected().view.selected_chart().cloned();
        let key = chart.as_ref().map(Self::chart_key);
        if self.ppsr_key == key {
            return;
        }
        self.ppsr_key = key;
        self.ppsr_task = None;
        let Some(chart) = chart else {
            crate::plugins::clear_chart_selected_reports();
            return;
        };
        let path = match Self::resolve_local_path(&chart) {
            Ok(Some(path)) => path,
            _ => {
                crate::plugins::clear_chart_selected_reports();
                return;
            }
        };
        let job = crate::plugins::begin_chart_selected();
        let chart_set = if matches!(chart.chart_type, ChartType::Integrated | ChartType::Phigros) { "phigros" } else { "phira" };
        let root = dir::charts();
        self.ppsr_task = Some(Box::pin(async move {
            let source = if path.starts_with(':') {
                let mut fs = fs_from_path(&path)?;
                let info = fs::load_info(fs.as_mut()).await?;
                let bytes = GameScene::load_chart_bytes(fs.as_mut(), &info).await?;
                crate::plugins::SelectedSource::Embedded { info, bytes }
            } else {
                crate::plugins::SelectedSource::Local(std::path::PathBuf::from(root?).join(path))
            };
            crate::plugins::run_selected(job, source, chart_set).await
        }));
    }

    /// Windows：搜索框走系统原生输入点（和设置页 / 登录页同一套），
    /// 这样中文输入法、光标、选区、Ctrl+A/C/V 都由系统处理，不会有「打不了字」。
    #[cfg(target_os = "windows")]
    fn poll_search_native(&mut self) -> bool {
        if !self.search_active {
            return false;
        }
        crate::native_edit::begin_frame();
        crate::native_edit::edit("library_search", &mut self.search_str, true, false, false);
        let enter = crate::native_edit::enter_pressed();
        let esc = crate::native_edit::escape_pressed();
        crate::native_edit::end_frame();
        if crate::native_edit::is_focused("library_search") {
            self.search_selected = false;
            while get_char_pressed().is_some() {}
        } else {
            // 兜底：系统输入点这一帧没拿到键盘焦点（被别的窗口/控件抢走等）时，
            // 退回游戏自己的字符输入，保证点开搜索框后打字一定有字出来
            let mut batch = Vec::new();
            while let Some(c) = get_char_pressed() {
                batch.push(c);
            }
            for c in batch {
                match c {
                    '\u{8}' => {
                        self.search_str.pop();
                    }
                    c if !c.is_control() => self.search_str.push(c),
                    _ => {}
                }
            }
        }
        if esc {
            self.finish_search();
            return false;
        }
        if enter {
            self.finish_search();
            return true;
        }
        false
    }

    /// 进入内联搜索（不再弹 request_input 弹窗），弹出软键盘。
    fn begin_search(&mut self) {
        while get_char_pressed().is_some() {}
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            // iOS / Android 的内联键盘拿不到输入法的组合与语音输入：
            // 走引擎的系统输入框，结果由 take_input("search") 接收。
            request_input("search", InputBox::new().default_text(&self.search_str));
            return;
        }
        #[cfg(all(not(target_os = "ios"), not(target_os = "android")))]
        {
            self.search_active = true;
            self.show_keyboard(true);
        }
    }

    fn finish_search(&mut self) {
        if self.search_active {
            self.search_active = false;
            self.search_selected = false;
            self.show_keyboard(false);
        }
    }

    fn show_keyboard(&self, show: bool) {
        unsafe { get_internal_gl() }.quad_context.show_keyboard(show);
    }

    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn clip_set(&self, text: &str) {
        if !text.is_empty() {
            unsafe { get_internal_gl() }.quad_context.clipboard_set(text);
        }
    }

    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn clip_get(&self) -> Option<String> {
        unsafe { get_internal_gl() }.quad_context.clipboard_get()
    }

    /// 内联搜索：整批字符（中文输入法一次上屏多个字）先反转再插入以纠正顺序，
    /// 回车结束并返回 true。
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn poll_search_inline(&mut self) -> bool {
        if !self.search_active {
            return false;
        }
        // Windows IME 吞掉 Ctrl 组合键时用物理键状态兜底
        if let Some(shortcut) = prpr::shortcut::poll() {
            match shortcut {
                prpr::shortcut::Shortcut::SelectAll => self.search_selected = true,
                prpr::shortcut::Shortcut::Copy => self.clip_set(&self.search_str),
                prpr::shortcut::Shortcut::Cut => {
                    self.clip_set(&self.search_str);
                    self.search_str.clear();
                    self.search_selected = false;
                }
                prpr::shortcut::Shortcut::Paste => {
                    if let Some(clip) = self.clip_get() {
                        if self.search_selected {
                            self.search_str.clear();
                            self.search_selected = false;
                        }
                        self.search_str.push_str(&clip);
                    }
                }
            }
            while get_char_pressed().is_some() {}
            return false;
        }
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        if ctrl {
            let mut handled = true;
            if is_key_pressed(KeyCode::A) {
                self.search_selected = true;
            } else if is_key_pressed(KeyCode::C) {
                self.clip_set(&self.search_str);
            } else if is_key_pressed(KeyCode::X) {
                self.clip_set(&self.search_str);
                self.search_str.clear();
                self.search_selected = false;
            } else if is_key_pressed(KeyCode::V) {
                if let Some(clip) = self.clip_get() {
                    if self.search_selected {
                        self.search_str.clear();
                        self.search_selected = false;
                    }
                    self.search_str.push_str(&clip);
                }
            } else {
                handled = false;
            }
            if handled {
                while get_char_pressed().is_some() {}
                return false;
            }
        }
        let mut batch = String::new();
        let mut backspace_char = false;
        loop {
            match get_char_pressed() {
                None => break,
                Some(c) => {
                    match c {
                        '\u{1}' => {
                            self.search_selected = true;
                            continue;
                        }
                        '\u{3}' => {
                            self.clip_set(&self.search_str);
                            continue;
                        }
                        '\u{18}' => {
                            self.clip_set(&self.search_str);
                            self.search_str.clear();
                            self.search_selected = false;
                            continue;
                        }
                        '\u{16}' => {
                            if let Some(clip) = self.clip_get() {
                                if self.search_selected {
                                    self.search_str.clear();
                                    self.search_selected = false;
                                }
                                self.search_str.push_str(&clip);
                            }
                            continue;
                        }
                        _ => {}
                    }
                    if c == '\r' || c == '\n' {
                        self.finish_search();
                        return true;
                    }
                    if c == '\u{8}' {
                        if !is_key_pressed(KeyCode::Backspace) {
                            if self.search_selected {
                                self.search_str.clear();
                                self.search_selected = false;
                            } else {
                                self.search_str.pop();
                            }
                            backspace_char = true;
                        }
                        continue;
                    }
                    if c == '\u{7f}' {
                        if !is_key_pressed(KeyCode::Delete) {
                            self.search_str.pop();
                            backspace_char = true;
                        }
                        continue;
                    }
                    if c.is_control() {
                        continue;
                    }
                    batch.push(c);
                }
            }
        }
        if !batch.is_empty() {
            if self.search_selected {
                self.search_str.clear();
                self.search_selected = false;
            }
            // 与旧 InputDialog 一致：输入法一次提交的一批字符按反序到达，反转后才是正确顺序
            for c in batch.chars().rev() {
                self.search_str.push(c);
            }
        }
        if is_key_pressed(KeyCode::Backspace) {
            if self.search_selected {
                self.search_str.clear();
                self.search_selected = false;
            } else {
                self.search_str.pop();
            }
            self.search_backspace_hold = 0.;
        } else if !backspace_char && is_key_down(KeyCode::Backspace) {
            self.search_backspace_hold += get_frame_time().min(0.1);
            if self.search_backspace_hold >= 0.33 {
                if self.search_selected {
                    self.search_str.clear();
                    self.search_selected = false;
                } else {
                    self.search_str.pop();
                }
                self.search_backspace_hold = 0.30;
            }
        } else {
            self.search_backspace_hold = 0.;
        }
        false
    }

    fn render_modify_toggle(ui: &mut Ui, x: f32, y: f32, label: &str, on: bool, btn: &mut DRectButton, t: f32) {
        ui.text(label)
            .pos(x, y)
            .anchor(0., 0.)
            .size(0.4)
            .draw();
        let sw = 0.12;
        let sh = 0.06;
        let sr = Rect::new(x + 0.5, y - 0.005, sw, sh);
        btn.render_shadow(ui, sr, t, |ui, _| {
            ui.fill_path(&sr.rounded(sh / 2.), if on { Color::new(0.3, 0.7, 0.3, 1.) } else { semi_black(0.5) });
            let cr = if on {
                Rect::new(sr.right() - sh + 0.005, sr.y + 0.005, sh - 0.01, sh - 0.01)
            } else {
                Rect::new(sr.x + 0.005, sr.y + 0.005, sh - 0.01, sh - 0.01)
            };
            ui.fill_path(&cr.rounded(cr.h / 2.), WHITE);
        });
    }

    fn total_page(&self) -> u64 {
        if self.tabs.selected().ty == ChartListType::Local {
            0
        } else {
            self.online_total_page
        }
    }

    fn start_next_batch_download(&mut self) {
        if let Some(queue) = &mut self.batch_download_queue {
            if let Some((info, chart)) = queue.pop() {
                *self.batch_download_current_name.lock().unwrap() = info.name.clone();
                match SongScene::global_start_download(info, chart, None) {
                    Ok(dl) => self.batch_download_current = Some(dl),
                    Err(err) => {
                        show_error(err);
                        self.batch_download_queue = None;
                        self.batch_download_current = None;
                    }
                }
            } else {
                self.batch_download_queue = None;
                self.batch_download_current = None;
                show_message(tl!("multi-download-complete")).ok();
                NEED_UPDATE.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn load_online(&mut self) {
        if get_data().config.offline_mode {
            show_message(tl!("offline-mode")).error();
            return;
        }
        if get_data().me.is_none() {
            show_error(anyhow!(tl!("must-login")));
            return;
        }
        if !check_read_tos_and_policy(false, false) {
            return;
        }
        self.tabs.selected_mut().view.reset_scroll();
        self.tabs.selected_mut().view.clear();
        let page = self.current_page;
        let search = self.search_str.clone();
        let order = {
            let order = match self.current_order {
                ChartOrder::Default => "updated",
                ChartOrder::Name => "name",
                ChartOrder::Rating => "rating",
                ChartOrder::Difficulty => "difficulty",
            };
            if self.order_rev {
                format!("-{order}")
            } else {
                order.to_owned()
            }
        };
        let tags = self
            .tags
            .tags
            .tags()
            .iter()
            .cloned()
            .chain(self.tags.unwanted.as_ref().unwrap().tags().iter().map(|it| format!("-{it}")))
            .join(",");
        let division = self.tags.division;
        let rating_range = format!("{},{}", self.rating.rate.score as f32 / 10., self.rating.rate_upper.as_ref().unwrap().score as f32 / 10.);
        let chosen = self.tabs.selected().ty;
        let popular = chosen == ChartListType::Popular;
        let typ = match chosen {
            ChartListType::Ranked => 0,
            ChartListType::Special => 1,
            ChartListType::Unstable => 2,
            _ => -1,
        };
        let by_me = if self.tags.show_me {
            get_data().me.as_ref().map(|it| it.id)
        } else {
            None
        };
        let show_unreviewed = self.tags.show_unreviewed;
        let show_stabilize = self.tags.show_stabilize;
        self.online_task = Some(Task::new(async move {
            let mut q = Client::query::<Chart>();
            if popular {
                q = q.suffix("/popular");
            } else {
                q = q.search(search).order(order).tags(tags).query("rating", rating_range);
            }
            if let Some(me) = by_me {
                q = q.query("uploader", me.to_string());
            }
            if show_stabilize {
                q = q.query("stableRequest", "true");
            } else if show_unreviewed {
                q = q.query("reviewed", "false").query("stableRequest", "false");
            }
            let (remote_charts, count) = q
                .query("type", typ.to_string())
                .query("division", division)
                .page(page)
                .page_num(PAGE_NUM)
                .send()
                .await?;
            let total_page = if count == 0 { 0 } else { (count - 1) / PAGE_NUM + 1 };
            let charts: Vec<_> = remote_charts.iter().map(ChartDisplayItem::from_remote).collect();
            Ok((charts, remote_charts, total_page))
        }));
    }

    fn load_xcsim(&mut self) {
        if !crate::xcsim::is_logged_in() {
            self.tabs.selected_mut().view.reset_scroll();
            self.tabs.selected_mut().view.clear();
            self.xcsim_charts = None;
            self.online_total_page = 0;
            return;
        }
        self.tabs.selected_mut().view.reset_scroll();
        self.tabs.selected_mut().view.clear();
        self.online_total_page = 0;
        let page = self.current_page;
        let search = self.search_str.clone();
        let access_token = crate::xcsim::account().access_token.clone();
        self.xcsim_task = Some(Task::new(async move {
            let (charts, count) = crate::xcsim::fetch_charts(
                access_token.as_deref(),
                Some(&search),
                page as u32,
                PAGE_NUM as u32,
            )
            .await?;
            let total_page = if count == 0 { 0 } else { (count - 1) / PAGE_NUM as u64 + 1 };
            let display_items: Vec<_> = charts
                .iter()
                .map(|c| {
                    let illu = if let Some(illu_url) = &c.illustration {
                        let illu_url = crate::xcsim::rehost_url(illu_url);
                        Illustration {
                            texture: (crate::page::BLACK_TEXTURE.clone(), crate::page::BLACK_TEXTURE.clone()),
                            notify: Arc::default(),
                            task: Some(Task::new({
                                let illu_url = illu_url.clone();
                                async move {
                                    let bytes = reqwest::get(&illu_url).await?.bytes().await?;
                                    let image = image::load_from_memory(&bytes)?;
                                    Ok((image, None))
                                }
                            })),
                            loaded: Arc::default(),
                            blurred: Arc::default(),
                            blur_task: None,
                            load_time: f32::NAN,
                        }
                    } else {
                        Illustration::from_done(crate::page::BLACK_TEXTURE.clone())
                    };
                    ChartDisplayItem::new(
                        Some(ChartItem {
                            info: BriefChartInfo {
                                id: Some(c.id),
                                uploader: None,
                                name: c.name.clone(),
                                level: c.level.clone().unwrap_or_default(),
                                difficulty: c.difficulty.unwrap_or(0.),
                                intro: c.description.clone().unwrap_or_default(),
                                charter: c.charter.clone().unwrap_or_default(),
                                composer: c.composer.clone().unwrap_or_default(),
                                illustrator: c.illustrator.clone().unwrap_or_default(),
                                created: None,
                                updated: None,
                                chart_updated: None,
                                has_unlock: false,
                            },
                            local_path: None,
                            illu,
                            chart_type: ChartType::XCSim,
                            level_author: None,
                            xcsim_preview_url: c.preview.clone(),
                            xcsim_illustration_url: c.illustration.clone(),
                        }),
                        None,
                    )
                })
                .collect();
            Ok((display_items, total_page))
        }));
    }

    /// 加载PV服谱面列表（公开接口，无需登录）。
    /// GET UPLOAD_BASE/chart/list 一次返回全部，客户端做关键词过滤并按 id 排序，
    /// 单页全量展示（列表滚动查看，不做分页）。
    fn load_loc_srv(&mut self) {
        self.tabs.selected_mut().view.reset_scroll();
        self.tabs.selected_mut().view.clear();
        self.online_total_page = 0;
        let search = self.search_str.clone();
        self.loc_srv_task = Some(Task::new(async move {
            let resp = recv_raw(Client::get_to(crate::score_upload::UPLOAD_BASE, "/chart/list")).await?;
            let charts: Vec<LocSrvChart> = resp.json().await?;
            let mut charts: Vec<_> = charts
                .into_iter()
                .filter(|c| {
                    search.is_empty()
                        || c.file
                            .as_deref()
                            .is_some_and(|f| f.to_lowercase().contains(&search.to_lowercase()))
                        || c.uploader_name
                            .as_deref()
                            .is_some_and(|u| u.to_lowercase().contains(&search.to_lowercase()))
                })
                .collect();
            charts.sort_by_key(|c| c.id);
            let total_page = if charts.is_empty() { 0 } else { 1 };
            let display_items: Vec<_> = charts
                .iter()
                .map(|c| {
                    let name = c
                        .file
                        .as_deref()
                        .map(|f| {
                            Path::new(f)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or(f)
                                .to_string()
                        })
                        .unwrap_or_else(|| format!("Chart {}", c.id));
                    ChartDisplayItem::new(
                        Some(ChartItem {
                            info: BriefChartInfo {
                                id: Some(c.id),
                                uploader: None,
                                name,
                                level: String::new(),
                                difficulty: 0.,
                                intro: c.uploader_name.clone().unwrap_or_default(),
                                charter: String::new(),
                                composer: String::new(),
                                illustrator: String::new(),
                                created: None,
                                updated: None,
                                chart_updated: None,
                                has_unlock: false,
                            },
                            local_path: None,
                            illu: Illustration::from_done(crate::page::BLACK_TEXTURE.clone()),
                            chart_type: ChartType::LocalServer,
                            level_author: None,
                            xcsim_preview_url: None,
                            xcsim_illustration_url: None,
                        }),
                        None,
                    )
                })
                .collect();
            Ok((display_items, total_page))
        }));
    }

    /// 按当前选中的分栏重新加载列表
    fn reload_current_tab(&mut self) {
        match self.tabs.selected().ty {
            ChartListType::XCSim => self.load_xcsim(),
            ChartListType::LocalServer => self.load_loc_srv(),
            ChartListType::Phigros => self.load_phigros(),
            _ => self.load_online(),
        }
    }

    /// 加载 Phigros 官谱列表（数据源：7aGiven/Phigros_Resource，与 swordalt/phigros-chart-downloader 同源）
    /// 每首歌只出一项（不再把 EZ/HD/IN/AT 拆成 4 项）；难度由底部难度条切换（官方录屏里的操作方式），
    /// 列表里每行的定数 / 评级都按当前选中的难度显示。
    /// Phigros 栏不分页：一次把全部曲目都列出来。
    fn load_phigros(&mut self) {
        self.tabs.selected_mut().view.reset_scroll();
        self.tabs.selected_mut().view.clear();
        self.online_total_page = 0;
        self.pgr_diff_anim = None;
        self.pgr_sp_song = None;
        let search = self.search_str.trim().to_lowercase();
        let pgr_diff = self.pgr_diff;
        self.phigros_task = Some(Task::new(async move {
            let songs = crate::phigros::fetch_songs(false).await?;
            let mut all: Vec<(crate::phigros::PgrSong, usize)> = Vec::new();
            for song in &songs {
                let diff = crate::phigros::effective_diff(&song.diffs, pgr_diff);
                if !search.is_empty() {
                    let hit = |s: &str| s.to_lowercase().contains(&search);
                    let mut hit_any = hit(&song.name) || hit(&song.composer) || hit(&song.illustrator);
                    if !hit_any {
                        for d in 0..4 {
                            if song.diffs[d].is_none() {
                                continue;
                            }
                            let k = song.key(d);
                            if hit(&k.level()) || hit(&k.charter) {
                                hit_any = true;
                                break;
                            }
                        }
                    }
                    if !hit_any {
                        continue;
                    }
                }
                all.push((song.clone(), diff));
            }
            let total_page = if all.is_empty() { 0 } else { 1 };
            let items: Vec<ChartDisplayItem> = all
                .into_iter()
                .map(|(song, diff)| {
                    let key = song.key(diff);
                    let nid = crate::phigros::num_id(&key.id, key.diff);
                    let song_id = key.id.clone();
                    // 不分页后一次会建 332 项：曲绘任务必须等选中该项（notify）才真正去下载/解码，
                    // 否则一进 Phigros 栏就会同时发 332 个请求
                    let notify: Arc<tokio::sync::Notify> = Arc::default();
                    let illu = Illustration {
                        texture: (crate::page::BLACK_TEXTURE.clone(), crate::page::BLACK_TEXTURE.clone()),
                        notify: Arc::clone(&notify),
                        task: Some(Task::new(async move {
                            notify.notified().await;
                            let bytes = crate::phigros::fetch_illustration(&song_id).await?;
                            // PNG 解码是 CPU 活，丢到阻塞线程池，别卡住 tokio worker
                            let image = tokio::task::spawn_blocking(move || image::load_from_memory(&bytes)).await??;
                            Ok((image, None))
                        })),
                        loaded: Arc::default(),
                        blurred: Arc::default(),
                        blur_task: None,
                        load_time: f32::NAN,
                    };
                    ChartDisplayItem::new(
                        Some(ChartItem {
                            info: BriefChartInfo {
                                id: Some(nid),
                                uploader: None,
                                name: key.name.clone(),
                                level: key.level(),
                                difficulty: key.diff_val,
                                intro: String::new(),
                                charter: key.charter.clone(),
                                composer: key.composer.clone(),
                                illustrator: key.illustrator.clone(),
                                created: None,
                                updated: None,
                                chart_updated: None,
                                has_unlock: false,
                            },
                            local_path: None,
                            illu,
                            chart_type: ChartType::Phigros,
                            level_author: None,
                            xcsim_preview_url: None,
                            xcsim_illustration_url: None,
                        }),
                        None,
                    )
                })
                .collect();
            Ok((items, total_page))
        }));
    }

    fn sync_local(&mut self, s: &SharedState) {
        let mut charts_local = s.charts_local.iter().collect::<Vec<_>>();
        self.current_order.apply(&mut charts_local, |it| it);
        if self.order_rev {
            charts_local.reverse();
        }

        let search_by_id = if let Some(id_str) = self.search_str.strip_prefix('#') {
            id_str.trim().parse::<i32>().ok()
        } else {
            None
        };
        let local_matcher = |chart: &ChartItem| {
            if let Some(search_id) = search_by_id {
                chart.info.id == Some(search_id)
            } else {
                chart.info.name.to_ascii_lowercase().contains(&self.search_str.to_ascii_lowercase())
            }
        };

        let list = self.tabs.selected_mut();
        if list.ty == ChartListType::Local {
            let mut charts = Vec::new();
            if let Some(fav_index) = self.current_fav_index {
                let local_chart_map: HashMap<&str, &ChartItem> = charts_local.iter().map(|it| (it.local_path.as_deref().unwrap(), *it)).collect();
                charts.extend(get_data().collection_by_index(fav_index).charts.iter().filter_map(|it| {
                    if let Some(item) = local_chart_map.get(&*it.path) {
                        local_matcher(item).then(|| ChartDisplayItem::new(Some((*item).clone()), None))
                    } else if let Some(chart) = it.info.as_ref() {
                        search_by_id
                            .map_or_else(
                                || chart.info.name.to_ascii_lowercase().contains(&self.search_str.to_ascii_lowercase()),
                                |search_id| chart.info.id == Some(search_id),
                            )
                            .then(|| {
                                ChartDisplayItem::new(
                                    Some(ChartItem {
                                        info: chart.info.clone(),
                                        illu: Illustration::from_file_thumbnail(chart.illustration.clone()),
                                        local_path: None,
                                        chart_type: ChartType::Downloaded,
                                        level_author: None,
                                        xcsim_preview_url: None,
                                        xcsim_illustration_url: None,
                                    }),
                                    None,
                                )
                            })
                    } else if let Some(local_path) = it.find_local_path().unwrap() {
                        let item = local_chart_map.get(&*local_path).unwrap();
                        local_matcher(item).then(|| ChartDisplayItem::new(Some((*item).clone()), None))
                    } else {
                        warn!("No info found for chart ref {it:?}");
                        None
                    }
                }));
                self.current_order.apply(&mut charts, |it| it.chart.as_ref().unwrap());
                if self.order_rev {
                    charts.reverse();
                }
            } else {
                if cfg!(closed) {
                    charts.push(ChartDisplayItem::new(None, None));
                }
                let chapter_set = self.chapter_filter.as_ref().map(|it| &it.charts);
                charts.extend(
                    charts_local
                        .iter()
                        .filter(|it| {
                            local_matcher(it)
                                && chapter_set.is_none_or(|set| it.local_path.as_deref().is_some_and(|p| set.contains(p)))
                        })
                        .map(|it| ChartDisplayItem::new(Some((*it).clone()), None)),
                )
            }
            list.view.set(s.t, charts);
        } else if list.ty == ChartListType::Builtin {
            let mut charts = s.charts_builtin.clone();
            self.current_order.apply(&mut charts, |it| it);
            if self.order_rev {
                charts.reverse();
            }
            let charts: Vec<_> = charts
                .into_iter()
                .filter(|it| local_matcher(it))
                .map(|it| ChartDisplayItem::new(Some(it), None))
                .collect();
            list.view.set(s.t, charts);
        }
    }

    fn on_order_update(&mut self, s: &mut SharedState) {
        let list = self.tabs.selected_mut();
        if list.ty == ChartListType::Local || list.ty == ChartListType::Builtin {
            self.sync_local(s);
        } else {
            self.current_page = 0;
            self.load_online();
        }
    }

    fn check_fav_page(&mut self, s: &mut SharedState) {
        if let Some(result) = FAV_PAGE_RESULT.with(|it| it.borrow_mut().take()) {
            self.current_fav_index = result;
            self.sync_local(s);
        }
    }

    fn update_order_meta_menu_options(&mut self) {
        self.order_meta_menu.set_options(vec![
            tl!("order-by", "order" => self.current_order.label()),
            if self.order_rev { tl!("order-desc") } else { tl!("order-asc") }.into(),
        ]);
    }

    fn get_move_fav_menu_options(&mut self) -> Option<Vec<String>> {
        let sel = self.tabs.selected().view.multi_select.as_ref()?;
        if sel.is_empty() {
            return None;
        }
        let data = get_data();
        let mut options = Vec::new();
        self.manage_fav_menu_options.clear();
        for uuid in data.collection_uuids() {
            let col = data.collection_info(uuid);
            if !col.is_owned() {
                continue;
            }
            let paths = col.charts.iter().collect::<HashSet<_>>();
            let all_in = sel.iter().all(|chart_ref| paths.contains(chart_ref));
            self.manage_fav_menu_options.push((*uuid, all_in));
            options.push(format!("{} {}", if all_in { '\u{2713}' } else { ' ' }, col.name));
        }
        Some(options)
    }
}

pub struct ExportConfig {
    pub file: File,
    pub deleter: Box<dyn FnOnce() -> io::Result<()> + Send>,
}

#[derive(Serialize, Deserialize)]
pub struct ExportInfo {
    pub exported_at: DateTime<Utc>,
    pub version: String,
}

pub(crate) static EXPORT_CONFIG: Mutex<Option<io::Result<ExportConfig>>> = Mutex::new(None);
#[cfg(target_os = "ios")]
pub(crate) static EXPORT_PICKER_PATH: Mutex<Option<String>> = Mutex::new(None);

#[cfg(target_os = "ios")]
fn present_export_picker(path: String) {
    use objc2::{available, define_class, rc::Retained, runtime::ProtocolObject, MainThreadMarker, MainThreadOnly};
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString, NSURL};
    use objc2_ui_kit::{UIDocumentPickerDelegate, UIDocumentPickerViewController};

    thread_local! {
        static DELEGATE: RefCell<Option<Retained<PickerDelegate>>> = const { RefCell::new(None) };
    }

    define_class! {

        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        struct PickerDelegate;

        unsafe impl NSObjectProtocol for PickerDelegate {}

        unsafe impl UIDocumentPickerDelegate for PickerDelegate {

            #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
            fn did_pick_documents_at_urls(&self, _controller: &UIDocumentPickerViewController, _urls: &NSArray<NSURL>) {
                show_message(tl!("exported")).ok();
            }
        }
    }

    impl PickerDelegate {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(());
            unsafe { objc2::msg_send![super(this), init] }
        }
    }

    let mtm = MainThreadMarker::new().unwrap();

    let url = NSURL::fileURLWithPath(&NSString::from_str(&path));
    let urls = NSArray::from_retained_slice(&[url]);
    let picker = UIDocumentPickerViewController::alloc(mtm);
    let picker = if available!(ios = 14.0.0) {
        UIDocumentPickerViewController::initForExportingURLs_asCopy(picker, &urls, true)
    } else {
        #[allow(deprecated)]
        {
            use objc2_ui_kit::UIDocumentPickerMode;
            UIDocumentPickerViewController::initWithURLs_inMode(picker, &urls, UIDocumentPickerMode::ExportToService)
        }
    };
    let dlg_obj = PickerDelegate::new(mtm);
    picker.setDelegate(Some(ProtocolObject::from_ref(&*dlg_obj)));
    DELEGATE.with(|it| *it.borrow_mut() = Some(dlg_obj));

    if let Some(controller) = inputbox::backend::IOS::get_top_view_controller(mtm) {
        controller.presentViewController_animated_completion(&picker, true, None);
    } else {
        show_error(Error::msg("Failed to present export dialog"));
    }
}

pub fn request_export(suggested_name: String) {
    // 谱面导出：允许 .pez / .zip 两种
    request_export_filtered(
        suggested_name,
        vec![
            (tl!("filter-rpe-charts").to_string(), vec!["pez".to_string()]),
            (tl!("filter-zip-charts").to_string(), vec!["zip".to_string()]),
        ],
    );
}

/// 指定过滤器调用导出对话框（桌面端的「保存类型」只显示这里给出的扩展名）
pub fn request_export_filtered(suggested_name: String, filters: Vec<(String, Vec<String>)>) {
    cfg_if::cfg_if! {
        if #[cfg(target_os = "android")] {
            unsafe {
                let env = miniquad::native::attach_jni_env();
                let ctx = ndk_context::android_context().context();
                let class = (**env).GetObjectClass.unwrap()(env, ctx);
                let method =
                    (**env).GetMethodID.unwrap()(env, class, c"showExportDialog".as_ptr() as _, c"(Ljava/lang/String;)V".as_ptr() as _);
                let url = std::ffi::CString::new(suggested_name).unwrap();
                (**env).CallVoidMethod.unwrap()(
                    env,
                    ctx,
                    method,
                    (**env).NewStringUTF.unwrap()(env, url.as_ptr()),
                );
            }
        } else if #[cfg(target_os = "ios")] {
            use objc2_foundation::NSTemporaryDirectory;

            let dir = NSTemporaryDirectory();
            let output_path = std::path::PathBuf::from(dir.to_string()).join(&suggested_name);
            let output_path_str = output_path.to_string_lossy().to_string();
            let config = File::create(&output_path).map(|file| {
                let delete_path = output_path.clone();
                ExportConfig {
                    file,
                    deleter: Box::new(move || {
                        *EXPORT_PICKER_PATH.lock().unwrap() = None;
                        std::fs::remove_file(delete_path)
                    }),
                }
            });
            if config.is_ok() {
                EXPORT_PICKER_PATH.lock().unwrap().replace(output_path_str);
            }
            EXPORT_CONFIG.lock().unwrap().replace(config);
        } else if #[cfg(target_env = "ohos")] {
            miniquad::native::call_request_callback(format!("{{\"action\":\"request_export\",\"filename\":\"{}\"}}", suggested_name));
        } else {
            let mut dialog = rfd::FileDialog::new()
                .set_title(tl!("multi-export-title"))
                .set_file_name(&suggested_name);
            for (label, exts) in &filters {
                dialog = dialog.add_filter(label, exts);
            }
            if let Some(output_path) = dialog.save_file() {
                let config = File::create(&output_path).map(|file| ExportConfig {
                    file,
                    deleter: Box::new(move || std::fs::remove_file(output_path)),
                });
                EXPORT_CONFIG.lock().unwrap().replace(config);
            }
        }
    }
}

pub fn take_export() -> Option<io::Result<ExportConfig>> {
    EXPORT_CONFIG.lock().unwrap().take()
}
pub fn resolve_export() {
    #[cfg(target_os = "ios")]
    {
        if let Some(path) = EXPORT_PICKER_PATH.lock().unwrap().clone() {
            present_export_picker(path);
        } else {
            show_message(tl!("exported")).ok();
        }
    }
    #[cfg(not(target_os = "ios"))]
    show_message(tl!("exported")).ok();
}

#[cfg(target_os = "android")]
fn delete_uri(uri: Global<JObject<'static>>) {
    JavaVM::singleton()
        .unwrap()
        .attach_current_thread(|env| -> jni::errors::Result<()> {
            let ctx = ndk_context::android_context().context();
            let ctx = unsafe { JObject::from_raw(env, ctx as _) };
            env.call_method(ctx, jni_str!("deleteUri"), jni_sig!("(Landroid/net/Uri;)V"), &[uri.as_ref().into()])?;
            Ok(())
        })
        .unwrap();
}

#[cfg(target_os = "android")]
#[export_name = "Java_quad_1native_QuadNative_processExportFd"]
extern "system" fn process_export_fd(mut env: EnvUnowned, _: jni::objects::JClass, uri: jni::objects::JObject, fd: jni::sys::jint) {
    use std::os::fd::FromRawFd;
    env.with_env(|env| -> jni::errors::Result<()> {
        let uri = env.new_global_ref(uri)?;
        let file = unsafe { File::from_raw_fd(fd as _) };
        EXPORT_CONFIG.lock().unwrap().replace(Ok(ExportConfig {
            file,
            deleter: Box::new(|| {
                delete_uri(uri);
                Ok(())
            }),
        }));
        Ok(())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[cfg(target_env = "ohos")]
mod ohos_export {
    use super::*;
    use napi_derive_ohos::napi;
    #[napi]
    #[allow(dead_code)]
    pub fn process_export_fd_ohos(fd: u32) {
        use std::os::fd::FromRawFd;
        let file = unsafe { File::from_raw_fd(fd as _) };
        EXPORT_CONFIG.lock().unwrap().replace(Ok(ExportConfig {
            file,
            deleter: Box::new(|| Ok(())),
        }));
    }
}

impl Drop for LibraryPage {
    fn drop(&mut self) {
        // 页面销毁时把试听停掉，并恢复主页 BGM
        for list in self.tabs.iter_mut() {
            list.view.stop_preview();
        }
        crate::scene::HOME_BGM_SUSPEND.store(false, Ordering::SeqCst);
    }
}

impl Page for LibraryPage {
    fn label(&self) -> Cow<'static, str> {
        // 新版整页界面自带返回块和列表名，不再显示框架默认的「< 谱面库」标题
        "".into()
    }

    /// 主页 ↔ 谱面库：黑屏过场（淡到全黑再切页、从全黑淡出）
    fn black_transition(&self) -> bool {
        true
    }

    fn back_button_rect(&self, _ui: &Ui) -> Option<Rect> {
        Some(self.back_rect)
    }

    fn on_back_pressed(&mut self, s: &mut SharedState) -> bool {
        if let Some(song) = &mut self.song_overlay {
            // 浮层（菜单 / 侧栏 / 渲染设置）开着时，返回键先关浮层而不是直接把整个谱面库退掉
            if song.embed_back(s.t, s.rt) {
                return true;
            }
        }
        if self.course_selection.is_some() {
            self.exit_course();
            true
        } else {
            false
        }
    }

    fn enter(&mut self, s: &mut SharedState) -> Result<()> {
        // 自建章节视图：从「编辑章节」浮层返回后同步章节最新的名称 / 高级设置（成员谱面锁定不变）；
        // 若该章节已在编辑器里被删除，直接退回章节页
        if let Some(k) = self.chapter_filter.as_ref().map(|it| it.k) {
            let latest = get_data().user_chapters.get(k).map(|ch| (ch.name.clone(), ch.hp, ch.charts.clone()));
            match latest {
                Some((name, hp, charts)) => {
                    if let Some(cv) = &mut self.chapter_filter {
                        cv.name = name;
                        cv.hp = hp;
                        cv.charts = charts.into_iter().collect();
                    }
                }
                None => {
                    self.next_page = Some(NextPage::Pop);
                    return Ok(());
                }
            }
        }
        // 只要在谱面库里（包括从游玩 / 子页面返回后重新 enter），主页 BGM 一律静音，
        // 避免返回瞬间 BGM 淡入半秒又被试听掐断；离开页面（Drop）时再恢复。
        crate::scene::HOME_BGM_SUSPEND.store(true, Ordering::SeqCst);
        // 从游玩页 / 子页面回来：内嵌详情浮层和上一轮的离场状态都清掉
        self.song_overlay = None;
        self.song_overlay_key = None;
        self.pending_scene = None;
        self.play_task = None;
        self.last_played = None;
        self.pending_download = 0;
        self.pending_download_key = None;
        // 重进谱面库时重置插件分析，确保插件重载/设置变化后也会重新算
        self.ppsr_key = None;
        self.ppsr_task = None;
        crate::plugins::clear_chart_selected_reports();
        if FAV_UPDATED.swap(false, Ordering::SeqCst) {
            self.sync_local(s);
        }
        // 从 Desultory Signals 选难度过场返回：enter 已清完上一轮状态，这里再自动进入所选难度
        if let Some(chosen) = self.pending_ds_launch.take() {
            self.pgr_sp_song = None;
            self.pgr_diff = chosen.min(3);
            self.pgr_apply_diff_to_list();
            self.official_ds_skip_once = Some(self.pgr_diff);
            self.start_game(s, false)?;
        }
        Ok(())
    }

    fn on_result(&mut self, res: Box<dyn Any>, s: &mut SharedState) -> Result<()> {
        // Desultory Signals 过场里玩家亲手选的难度：记下难度，等 enter() 后自动开打
        let res = match res.downcast::<usize>() {
            Ok(diff) => {
                self.pgr_sp_song = None;
                self.pgr_diff = (*diff).min(3);
                self.pgr_apply_diff_to_list();
                self.official_ds_skip_once = Some(self.pgr_diff);
                self.pending_ds_launch = Some(self.pgr_diff);
                return Ok(());
            }
            Err(res) => res,
        };
        let res = match res.downcast::<bool>() {
            Err(res) => res,
            Ok(delete) => {
                self.tabs.selected_mut().view.on_result(s.t, *delete);
                return Ok(());
            }
        };
        // 正常游玩结束 / 结算页点重试回来：成绩本身已由 global_launch 的 save_fn 写进 data，
        // 这里补上原本独立 song.rs on_result 里的 Steam 统计、成就和列表刷新
        let res = match res.downcast::<SimpleRecord>() {
            Ok(rec) => {
                if let Some(meta) = self.last_played.take() {
                    let score = rec.score.max(0) as u64;
                    crate::steam::on_song_result(score as u32, rec.accuracy, rec.full_combo, &meta.name);
                    crate::achievement::record_play(score, &meta.level, meta.difficulty, rec.accuracy, rec.full_combo, None);
                    let _ = &meta.chart_type;
                }
                s.reload_local_charts();
                self.sync_local(s);
                return Ok(());
            }
            Err(res) => res,
        };
        // 加载页失败（谱面加载出错等）
        match res.downcast::<anyhow::Error>() {
            Ok(error) => {
                show_error(error.context("加载谱面失败"));
                return Ok(());
            }
            Err(res) => {
                // 调整延迟（TweakOffset）回来：把新偏移写回谱面的 info.yml / offset 文件
                if let Ok(offset) = res.downcast::<Option<f32>>() {
                    if let Err(err) = self.apply_offset_result(*offset) {
                        show_error(err.context("保存延迟偏移失败"));
                    }
                }
            }
        }
        Ok(())
    }

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        let t = s.t;
        if self.sync_fav_task.is_some()
            || self.export_task.is_some()
            || self.multi_create_fav_task.is_some()
            || self.manage_fav_pre_task.is_some()
            || self.manage_fav_task.is_some()
            || self.refresh_local_fav_task.is_some()
        {
            return Ok(true);
        }
        if self.play_task.is_some() || self.pending_scene.is_some() {
            return Ok(true);
        }
        // 内嵌详情浮层（song.rs 的侧栏 / 菜单 / 弹窗 / 渲染设置）：打开时优先接收触摸
        if let Some(song) = &mut self.song_overlay {
            if song.embed_touch(touch, t, s.rt)? {
                return Ok(true);
            }
            if song.overlay_active() {
                // 浮层开着但这一下没被触摸层处理掉（例如侧栏编辑面板里的 ui.button，要等 render 阶段判定点击）：
                // 既不吞掉（吞了按钮就点不到），也不能继续往下交给选谱轮盘。
                return Ok(false);
            }
        }
        // PPSR v2 难度分析浮动面板（与 song.rs 一样：面板拖动/收起按钮优先吃掉触摸）
        if self.ppsr_panel.touch(touch) {
            return Ok(true);
        }
        if self.ppsr_toggle.touch(touch, t) {
            self.ppsr_collapsed = !self.ppsr_collapsed;
            return Ok(true);
        }
        let choose_cover = CHOOSE_COVER.load(Ordering::Relaxed);
        if !choose_cover {
            // 内置谱修改弹窗
            if self.show_modify_dialog {
                let dr = Ui::dialog_rect().nonuniform_feather(0.04, 0.05);
                // 点击弹窗外关闭
                if !dr.contains(touch.position) {
                    self.show_modify_dialog = false;
                    return Ok(true);
                }
                if self.modify_close_btn.touch(touch, t) {
                    self.show_modify_dialog = false;
                    return Ok(true);
                }
                if self.modify_aspect_btn.touch(touch, t) {
                    self.finish_search();
                    request_input("modify_aspect", InputBox::new().default_text(&self.modify_aspect));
                    return Ok(true);
                }
                if self.modify_force_btn.touch(touch, t) {
                    self.modify_force_aspect = !self.modify_force_aspect;
                    return Ok(true);
                }
                if self.modify_speed_btn.touch(touch, t) {
                    self.modify_new_speed = !self.modify_new_speed;
                    return Ok(true);
                }
                if self.modify_attach_btn.touch(touch, t) {
                    self.modify_attach_ui = !self.modify_attach_ui;
                    return Ok(true);
                }
                return Ok(true);
            }
            if self.order_menu.showing() {
                self.order_menu.touch(touch, t);
                return Ok(true);
            }
            if self.order_meta_menu.showing() {
                self.order_meta_menu.touch(touch, t);
                return Ok(true);
            }
            if self.manage_fav_menu.showing() {
                self.manage_fav_menu.touch(touch, t);
                return Ok(true);
            }
            if self.multi_operation_menu.showing() {
                self.multi_operation_menu.touch(touch, t);
                return Ok(true);
            }
            if self.multi_select_menu.showing() {
                self.multi_select_menu.touch(touch, t);
                return Ok(true);
            }
            if self.tab_menu.showing() {
                self.tab_menu.touch(touch, t);
                return Ok(true);
            }
            if self.tags.touch(touch, t) {
                return Ok(true);
            }
            if self.rating.touch(touch, t) {
                return Ok(true);
            }
        }
        // Windows：搜索激活时，点到搜索框外面就结束输入（原生输入点要把焦点还给游戏窗口）
        #[cfg(target_os = "windows")]
        if self.search_active && touch.phase == TouchPhase::Started {
            let inside = self.search_rect.contains(touch.position)
                || self.tab_title_btn.contains(touch.position)
                || self.search_clr_btn.contains(touch.position);
            if !inside {
                self.finish_search();
            }
        }
        // ===== 顶层控件（画在曲绘之上，先于列表接收触摸）=====
        // 自建章节视图锁在本地 tab：点顶部章节名直接打开该章节的「编辑 / 高级设置」；创建章节模式里禁用分类条
        if let Some(k) = self.chapter_filter.as_ref().map(|it| it.k) {
            if self.tab_title_btn.touch(touch) {
                button_hit();
                self.finish_search();
                self.next_page = Some(NextPage::Overlay(Box::new(ChapterEditorPage::new(k))));
                return Ok(true);
            }
        } else if self.creating_chapter {
            if self.tab_title_btn.contains(touch.position) {
                return Ok(true);
            }
        } else if self.tab_title_btn.touch(touch) {
            button_hit();
            self.search_btn.invalidate();
            self.finish_search();
            self.need_show_tab_menu = true;
            return Ok(true);
        }
        // ===== 课题模式（与谱面库一体）顶部「课题模式」条 + 右侧课题面板按钮 =====
        if (self.creating_chapter || self.chapter_filter.is_some()) && touch.phase == TouchPhase::Started {
            // 创建章节 / 自建章节视图里不切课题态
        } else if self.course_tab_btn.touch(touch, t) {
            self.finish_search();
            if self.course_selection.is_some() {
                self.exit_course();
            } else {
                self.enter_course_state();
            }
            button_hit();
            return Ok(true);
        }
        if self.course_selection.is_some() {
            if self.course_undo_btn.touch(touch, t) {
                let popped = self.course_selection.as_mut().and_then(|v| v.pop());
                if popped.is_some() {
                    button_hit();
                }
                self.course_undo_btn.invalidate();
                return Ok(true);
            }
            if self.course_add_btn.touch(touch, t) {
                self.add_course_chart();
                return Ok(true);
            }
            if self.course_play_btn.touch(touch, t) {
                self.start_course(s)?;
                return Ok(true);
            }
            // 课题 HP 调整：开关 / 血量上限档位 / 扣血条件
            if self.course_hp_btn.touch(touch, t) {
                self.course_hp_on = !self.course_hp_on;
                button_hit();
                self.course_hp_btn.invalidate();
                return Ok(true);
            }
            if self.course_hp_on && self.course_hp_val_btn.touch(touch, t) {
                self.course_hp_idx = (self.course_hp_idx + 1) % HP_MAX_OPTIONS.len();
                button_hit();
                return Ok(true);
            }
            if self.course_hp_on && self.course_hp_cond_btn.touch(touch, t) {
                self.course_hp_lose = match self.course_hp_lose {
                    HpLoseCondition::BadOrMiss => HpLoseCondition::NonPerfect,
                    HpLoseCondition::NonPerfect => HpLoseCondition::BadOrMiss,
                };
                button_hit();
                return Ok(true);
            }
        }
        // 顶部工具栏「随机」：随机抽一首并滚过去
        if self.tabs.selected().view.multi_select.is_none() && self.random_btn.touch(touch, t) {
            self.finish_search();
            self.tabs.selected_mut().view.select_random();
            return Ok(true);
        }
        // 顶部工具栏「设置」：打开设置浮层（与主页「设置」一致）
        if self.settings_btn.touch(touch, t) {
            self.finish_search();
            self.next_page = Some(NextPage::Overlay(Box::new(SettingsPage::new(
                self.icons.icon.clone(),
                self.icons.lang.clone(),
            ))));
            return Ok(true);
        }
        if self.tabs.selected().view.multi_select.is_none() {
            // ===== 右上工具栏：… / ☆ / ✎ / ⓘ / 🔧 在原位完成 song.rs 详情页的对应行为（菜单 / 收藏 / 编辑 / 信息 / Mods）=====
            let mut tool = None;
            if self.tool_menu_btn.touch(touch, t) {
                tool = Some(SongTool::Menu);
            } else if self.tool_fav_btn.touch(touch, t) {
                tool = Some(SongTool::Fav);
            } else if self.edit_btn.touch(touch, t) {
                tool = Some(SongTool::Edit);
            } else if self.info_btn.touch(touch, t) {
                tool = Some(SongTool::Info);
            } else if self.tool_mod_btn.touch(touch, t) {
                tool = Some(SongTool::Mods);
            }
            if let Some(tool) = tool {
                self.open_song_tool(tool, s)?;
                return Ok(true);
            }
        }
        if !matches!(self.tabs.selected().ty, ChartListType::Local | ChartListType::Builtin | ChartListType::Phigros) {
            // 加载中禁止切换分页
            let is_loading = self.xcsim_task.is_some() || self.loc_srv_task.is_some() || self.phigros_task.is_some() || self.online_task.is_some();
            if !is_loading {
                if self.prev_page_btn.touch(touch, t) {
                    if self.current_page != 0 {
                        self.current_page -= 1;
                        self.reload_current_tab();
                    }
                    return Ok(true);
                }
                if self.next_page_btn.touch(touch, t) {
                    if self.current_page + 1 < self.total_page() {
                        self.current_page += 1;
                        self.reload_current_tab();
                    }
                    return Ok(true);
                }
            }
        }
        if self.tabs.selected().ty == ChartListType::XCSim && !crate::xcsim::is_logged_in() {
            if self.xcsim_login_btn.touch(touch, t) {
                self.finish_search();
                self.xcsim_login_step = 0;
                request_input("xcsim_username", InputBox::new().prompt(tl!("xcsim-username-prompt")));
                return Ok(true);
            }
        }

        match self.tabs.selected().ty {
            ChartListType::Local => {
                if self.tabs.selected().view.multi_select.is_none() {
                    if self.import_btn.touch(touch, t) {
                        // 走自动识别：选到的是资源包（含 click.png）就转资源包导入，
                        // 不要再当成谱面报“缺少 info.yml”
                        request_file("_import_auto");
                        return Ok(true);
                    }
                    if self.fav_btn.touch(touch, t) {
                        self.next_page = Some(NextPage::Overlay(Box::new(FavoritesPage::new(
                            self.icons.clone(),
                            self.rank_icons.clone(),
                            self.current_fav_index,
                            None,
                        ))));
                        return Ok(true);
                    }
                }
                if !self.search_str.is_empty() && self.search_clr_btn.touch(touch) {
                    button_hit();
                    self.search_str.clear();
                    self.finish_search();
                    self.sync_local(s);
                    return Ok(true);
                }
                if !self.search_clr_btn.contains(touch.position) && self.search_btn.touch(touch, t) {
                    self.begin_search();
                    return Ok(true);
                }
            }
            ChartListType::Ranked | ChartListType::Special | ChartListType::Unstable => {
                if !self.search_str.is_empty() && self.search_clr_btn.touch(touch) {
                    button_hit();
                    self.search_str.clear();
                    self.finish_search();
                    self.current_page = 0;
                    self.load_online();
                    return Ok(true);
                }
                if !self.search_clr_btn.contains(touch.position) && self.search_btn.touch(touch, t) {
                    self.begin_search();
                    return Ok(true);
                }
                if self.filter_btn.touch(touch, t) {
                    if self.filter_show_tag {
                        self.tags.enter(t);
                    } else {
                        self.rating.enter(t);
                    }
                    return Ok(true);
                }
            }
            ChartListType::Popular => {}
            ChartListType::Builtin => {
                if !self.search_str.is_empty() && self.search_clr_btn.touch(touch) {
                    button_hit();
                    self.search_str.clear();
                    self.finish_search();
                    self.sync_local(s);
                    return Ok(true);
                }
                if !self.search_clr_btn.contains(touch.position) && self.search_btn.touch(touch, t) {
                    self.begin_search();
                    return Ok(true);
                }
                if self.modify_btn.touch(touch, t) {
                    button_hit();
                    self.show_modify_dialog = true;
                    return Ok(true);
                }
            }
            ChartListType::XCSim => {
                if !self.search_str.is_empty() && self.search_clr_btn.touch(touch) {
                    button_hit();
                    self.search_str.clear();
                    self.finish_search();
                    self.current_page = 0;
                    self.load_xcsim();
                    return Ok(true);
                }
                if !self.search_clr_btn.contains(touch.position) && self.search_btn.touch(touch, t) {
                    self.begin_search();
                    return Ok(true);
                }
            }
            ChartListType::Phigros => {
                if !self.search_str.is_empty() && self.search_clr_btn.touch(touch) {
                    button_hit();
                    self.search_str.clear();
                    self.finish_search();
                    self.current_page = 0;
                    self.load_phigros();
                    return Ok(true);
                }
                if !self.search_clr_btn.contains(touch.position) && self.search_btn.touch(touch, t) {
                    self.begin_search();
                    return Ok(true);
                }
            }
            ChartListType::LocalServer => {
                if !self.search_str.is_empty() && self.search_clr_btn.touch(touch) {
                    button_hit();
                    self.search_str.clear();
                    self.finish_search();
                    self.current_page = 0;
                    self.load_loc_srv();
                    return Ok(true);
                }
                if !self.search_clr_btn.contains(touch.position) && self.search_btn.touch(touch, t) {
                    self.begin_search();
                    return Ok(true);
                }
            }
        }
        // 课题多选态下隐藏普通多选操作（导出/收藏/删除等），与 Pro 一致
        if self.course_selection.is_none() && self.tabs.selected_mut().view.multi_select.is_some() {
            if self.multi_operation_btn.touch(touch, t) {
                if self.creating_chapter {
                    // 「创建章节」模式：操作按钮 = 用当前选中的本地谱面创建章节（先输入章节名）
                    let empty = self.tabs.selected().view.multi_select.as_ref().is_none_or(|it| it.is_empty());
                    if empty {
                        show_message("请先选择至少一张谱面").warn();
                    } else {
                        self.finish_search();
                        request_input("new_chapter", InputBox::new());
                    }
                    return Ok(true);
                }
                let is_online = self.tabs.selected().ty != ChartListType::Local;
                let is_builtin = self.tabs.selected().ty == ChartListType::Builtin;
                let mut options = vec!["multi-export"];
                if !is_builtin {
                    options.extend(["multi-create-fav", "multi-manage-fav"]);
                }
                if is_online {
                    options.insert(0, "multi-download");
                }
                if self.tabs.selected_mut().view.allow_edit {
                    options.push("multi-delete");
                }
                self.multi_operation_menu
                    .set_options(options.iter().map(|it| tl!(*it).into_owned()).collect());
                self.multi_operation_options = options;
                self.need_show_multi_operation_menu = true;
                return Ok(true);
            }
            if self.multi_select_btn.touch(touch, t) {
                self.need_show_multi_select_menu = true;
                return Ok(true);
            }
            if self.multi_select_cancel_btn.touch(touch, t) {
                if self.creating_chapter {
                    // 「创建章节」模式下取消 = 放弃创建，回到章节页
                    self.creating_chapter = false;
                    self.tabs.selected_mut().view.multi_select = None;
                    self.next_page = Some(NextPage::Pop);
                } else {
                    self.tabs.selected_mut().view.multi_select = None;
                }
                return Ok(true);
            }
        }
        if self.order_btn.touch(touch, t) {
            self.need_show_order_meta_menu = true;
            return Ok(true);
        }

        // ===== Phigros 栏：底部难度条 EZ/HD/IN/AT 槽位点一下切难度（官方录屏里的操作，只给 Phigros）=====
        if self.tabs.selected().ty == ChartListType::Phigros
            && self.course_selection.is_none()
            && self.tabs.selected().view.multi_select.is_none()
            && touch.phase == TouchPhase::Started
        {
            for i in 0..4 {
                if self.pgr_slot_rects[i].contains(touch.position) {
                    self.pgr_switch_diff(i, t);
                    return Ok(true);
                }
            }
        }
        if touch.phase == TouchPhase::Started
            && self.anomaly_btn_rect.w > 0.
            && self.anomaly_btn_rect.h > 0.
            && self.anomaly_btn_rect.contains(touch.position)
        {
            button_hit();
            let data = get_data_mut();
            data.config.official_effects = !data.config.official_effects;
            let _ = save_data();
            return Ok(true);
        }

        // ===== 曲绘区域（全屏环形列表）=====
        if touch.phase == TouchPhase::Started && self.chrome_rects.iter().any(|r| r.contains(touch.position)) {
            return Ok(false);
        }
        let charts_view = &mut self.tabs.selected_mut().view;
        if charts_view.transiting() {
            return Ok(true);
        }
        let consumed = charts_view.touch(touch, t, s.rt)?;
        if consumed {
            return Ok(true);
        }
        if choose_cover {
            return Ok(true);
        }
        Ok(false)
    }

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        if let Some(page) = &mut self.challenge_launcher {
            page.update(s)?;
        }
        // 离开谱面库（打开收藏页 / 开始课题）时把试听停掉，回来后会按选中项重新播放
        if self.next_page.is_some() || self.challenge_launcher.is_some() {
            for list in self.tabs.iter_mut() {
                list.view.stop_preview();
            }
        }

        // 内置谱面列表懒加载：以前每次进谱面库都在后台重新解一遍内置谱面包（逐谱面建 ZipFileSystem + load_info，
        // 很吃 CPU，还会和曲绘加载抢线程导致进库卡一下）；现在只在真的切到「内置」tab 或进课题选择时才加载
        if !self.builtin_attempted
            && self.builtin_task.is_none()
            && s.charts_builtin.is_empty()
            && (self.tabs.selected().ty == ChartListType::Builtin || self.course_selection.is_some())
        {
            self.builtin_attempted = true;
            self.builtin_task = Some(load_builtin_task());
        }

        if let Some(task) = &mut self.builtin_task {
            if let Some(res) = task.take() {
                match res {
                    Ok(charts) => {
                        s.charts_builtin = charts;
                        if self.tabs.selected().ty == ChartListType::Builtin {
                            self.sync_local(s);
                        }
                    }
                    Err(err) => warn!("failed to load builtin charts: {err:?}"),
                }
                self.builtin_task = None;
            }
        }

        // 检查批量下载进度
        if let Some(dl) = &mut self.batch_download_current {
            if let Ok(Some(result)) = dl.check() {
                self.batch_download_progress.fetch_add(1, Ordering::Relaxed);
                self.batch_download_current = None;
                if result.is_some() {
                    self.start_next_batch_download();
                } else {
                    // 下载失败，继续下一个
                    self.start_next_batch_download();
                }
            }
        }

        if let Some(chosen_cover) = CHOSEN_COVER.with(|it| it.borrow_mut().take()) {
            CHOOSE_COVER.store(false, Ordering::Relaxed);
            self.next_page = Some(NextPage::Overlay(Box::new(FavoritesPage::new(
                self.icons.clone(),
                self.rank_icons.clone(),
                self.current_fav_index,
                Some(chosen_cover),
            ))));
        }

        self.check_fav_page(s);

        if self.tabs.selected().ty == ChartListType::Local && self.current_order == ChartOrder::Rating {
            self.current_order = ChartOrder::Default;
            self.order_rev = true;
        }

        self.tags.update(t);
        self.rating.update(t);

        // 选中项的排行榜名次（详情页同款 ldb 徽标）
        if let Some(task) = &mut self.ldb_task {
            if let Some(res) = task.take() {
                let rank = res.ok().and_then(|items| {
                    let me = get_data().me.as_ref().map(|it| it.id);
                    me.and_then(|id| items.iter().find(|it| it.player.id == id).map(|it| it.rank))
                });
                if let Some(id) = self.ldb_task_id.take() {
                    self.ldb_rank = Some((id, rank));
                }
                self.ldb_task = None;
            }
        }
        self.request_ldb_rank();
        self.update_ppsr_analysis();

        // 顶部「…」列表切换菜单
        self.tab_menu.update(t);
        if self.tab_menu.changed() {
            let idx = self.tab_menu.selected();
            if idx < 9 && self.chapter_filter.is_none() {
                self.tabs.goto(s.rt, idx);
            }
        }
        // 「创建章节」模式：锁在本地 tab 的多选态（切 tab / 退出多选都会清掉多选，这里兜底拉回）
        if self.creating_chapter {
            if self.tabs.selected().ty != ChartListType::Local {
                self.tabs.goto(s.rt, 0);
            }
            if let Some(list) = self.tabs.iter_mut().find(|it| it.ty == ChartListType::Local) {
                if list.view.multi_select.is_none() {
                    list.view.multi_select = Some(Vec::new());
                }
            }
        }

        let is_local = self.tabs.selected().ty == ChartListType::Local || self.tabs.selected().ty == ChartListType::Builtin;
        let is_xcsim = self.tabs.selected().ty == ChartListType::XCSim;
        let is_loc_srv = self.tabs.selected().ty == ChartListType::LocalServer;
        let is_phigros = self.tabs.selected().ty == ChartListType::Phigros;
        if self.tabs.changed() {
            // 切 tab：把所有 tab 的试听都停掉（每个 tab 各自持有 preview 的 Music，非选中 tab 的
            // view.update 不再跑，不手动停就会和新 tab 的试听叠在一起响）
            for list in self.tabs.iter_mut() {
                list.view.stop_preview();
                list.view.multi_select = None;
            }
            self.tabs.selected_mut().view.reset_scroll();
            self.online_task = None;
            self.xcsim_task = None;
            self.loc_srv_task = None;
            self.phigros_task = None;
            if is_local {
                self.sync_local(s);
            } else if is_xcsim {
                self.current_page = 0;
                self.load_xcsim();
            } else if is_loc_srv {
                self.current_page = 0;
                self.load_loc_srv();
            } else if is_phigros {
                self.current_page = 0;
                self.load_phigros();
            } else {
                self.current_page = 0;
                self.load_online();
            }
        }
        // 浮层里点了 ☆ / 收藏同步任务完成：当场刷新列表（以前只认 enter()，停在库里点收藏看不出变化）
        if FAV_UPDATED.swap(false, Ordering::SeqCst) && is_local {
            self.sync_local(s);
        }
        // 谱面合集页已移除：点击章节直接进入 Remember 章节（由主页章节按钮处理）
        if cfg!(closed) && self.tabs.selected_mut().view.clicked_special {
            self.tabs.selected_mut().view.clicked_special = false;
        }
        if let Some(task) = &mut self.next_page_task {
            if let Some(res) = poll_future(task.as_mut()) {
                self.next_page = Some(res?);
                self.next_page_task = None;
            }
        }

        if self.tags.show_rating {
            self.tags.show_rating = false;
            self.filter_show_tag = false;
            self.rating.enter(t);
        } else if self.tags_last_show && !self.tags.showing() {
            self.current_page = 0;
            self.load_online();
        }
        if self.rating.show_tags {
            self.rating.show_tags = false;
            self.filter_show_tag = true;
            self.tags.enter(t);
        } else if self.rating_last_show && !self.rating.showing() {
            self.current_page = 0;
            self.load_online();
        }
        self.tags_last_show = self.tags.showing();
        self.rating_last_show = self.rating.showing();
        if let Some(task) = &mut self.online_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => show_error(err.context(tl!("failed-to-load-online"))),
                    Ok(res) => {
                        self.online_total_page = res.2;
                        self.remote_charts = Some(res.1);
                        self.tabs.selected_mut().view.set(t, res.0);
                    }
                }
                self.online_task = None;
            }
        }
        if let Some(task) = &mut self.xcsim_login_task {
            if let Some(res) = task.take() {
                match res {
                    Ok((id, token, refresh_token)) => {
                        let data = crate::get_data_mut();
                        data.xcsim_account.id = Some(id);
                        data.xcsim_account.access_token = Some(token);
                        data.xcsim_account.refresh_token = Some(refresh_token);
                        let _ = crate::save_data();
                        show_message(tl!("xcsim-login-success")).ok();
                        self.load_xcsim();
                    }
                    Err(err) => {
                        show_error(err.context(tl!("xcsim-login-failed").to_string()));
                    }
                }
                self.xcsim_login_task = None;
            }
        }
        if let Some(task) = &mut self.xcsim_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => show_error(err.context("Failed to load XC-SIM charts")),
                    Ok((charts, total_page)) => {
                        self.online_total_page = total_page as u64;
                        self.tabs.selected_mut().view.set(t, charts);
                    }
                }
                self.xcsim_task = None;
            }
        }
        if let Some(task) = &mut self.loc_srv_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => show_error(err.context("Failed to load PV server charts")),
                    Ok((charts, total_page)) => {
                        self.online_total_page = total_page as u64;
                        self.tabs.selected_mut().view.set(t, charts);
                    }
                }
                self.loc_srv_task = None;
            }
        }
        if let Some(task) = &mut self.phigros_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => show_error(err.context("Failed to load Phigros charts")),
                    Ok((charts, total_page)) => {
                        self.online_total_page = total_page as u64;
                        self.tabs.selected_mut().view.set(t, charts);
                    }
                }
                self.phigros_task = None;
            }
        }
        self.order_menu.update(t);
        self.order_meta_menu.update(t);
        self.multi_operation_menu.update(t);
        self.multi_select_menu.update(t);
        for chart in &mut s.charts_local {
            chart.illu.notify();
            chart.illu.settle(t);
        }
        // ===== 内嵌详情（song.rs 状态机）+ 开始游玩的任务轮询 =====
        let rt = s.rt;
        // 选中项换了 → 内嵌浮层不再对应当前谱面，直接丢掉（下次点工具再按新选中项重建）
        let cur_key = self.tabs.selected().view.selected_chart().map(Self::chart_key);
        if let Some(k) = &self.song_overlay_key {
            if cur_key.as_deref() != Some(k.as_str()) {
                self.song_overlay = None;
                self.song_overlay_key = None;
            }
        }
        // 选中 Phigros 曲目且开着异象：按需后台预下载它的官方解锁 / 首次游玩演出视频
        if !self.render_clean && cfg!(feature = "video") && is_phigros && get_data().config.official_effects {
            let sel_official: Option<(String, Vec<&'static str>)> = self.tabs.selected().view.selected_chart().and_then(|c| {
                if c.chart_type != ChartType::Phigros {
                    return None;
                }
                let k = crate::phigros::lookup(c.info.id?)?;
                if k.id == crate::phigros::DS_SONG_ID {
                    let ids: Vec<&'static str> = crate::phigros::desultory_video_ids().to_vec();
                    Some((format!("{}|desultory", k.id), ids))
                } else {
                    let ids = crate::phigros::official_video_ids(&k.id, k.diff);
                    if ids.is_empty() {
                        None
                    } else {
                        Some((format!("{}|{}", k.id, k.diff), ids))
                    }
                }
            });
            if let Some((key, ids)) = sel_official {
                if self.last_official_prefetch.as_deref() != Some(key.as_str()) {
                    self.last_official_prefetch = Some(key);
                    crate::phigros::prefetch_official_videos(&ids);
                }
            } else {
                self.last_official_prefetch = None;
            }
        } else {
            self.last_official_prefetch = None;
        }
        let mut overlay_scene = None;
        if let Some(song) = &mut self.song_overlay {
            overlay_scene = song.embed_update(t, rt)?;
        }
        if let Some(scene) = overlay_scene {
            self.song_overlay = None;
            self.song_overlay_key = None;
            for list in self.tabs.iter_mut() {
                list.view.stop_preview();
            }
            match scene {
                NextScene::None | NextScene::Pop => {}
                NextScene::PopWithResult(res) => {
                    // song.rs 里删除谱面会 PopWithResult(true)：融合页里直接按当前选中项删掉
                    if res.downcast::<bool>().is_ok_and(|d| *d) {
                        self.tabs.selected_mut().view.delete_current()?;
                    }
                }
                other => {
                    self.pending_scene = Some(match other {
                        NextScene::Replace(sc) => NextScene::Overlay(sc),
                        x => x,
                    });
                }
            }
        }
        // 在线谱面点「开始」后的自动下载：发起下载 → 等下载结束 → 下好了刷新本地列表并直接开打
        if self.pending_download > 0 {
            let key_ok = self.pending_download_key.is_some()
                && self.pending_download_key == self.song_overlay_key
                && self.pending_download_key == cur_key;
            if !key_ok || self.song_overlay.is_none() {
                // 用户换了选中谱面 / 换了 tab / 浮层已经没了：放弃这次自动下载（下载遮罩随浮层一起丢）
                self.pending_download = 0;
                self.pending_download_key = None;
                self.song_overlay = None;
                self.song_overlay_key = None;
            } else if self.pending_download == 1 {
                // 等内嵌详情把线上谱面的 Chart 实体拉回来（embed_update 里已经轮询 load_task），再发起下载
                let res = match &mut self.song_overlay {
                    Some(song) => song.embed_try_start_download(),
                    None => Ok(false),
                };
                match res {
                    Ok(true) => self.pending_download = 2,
                    Ok(false) => {}
                    Err(err) => {
                        self.pending_download = 0;
                        self.pending_download_key = None;
                        self.song_overlay = None;
                        self.song_overlay_key = None;
                        show_error(err.context("下载谱面失败"));
                    }
                }
            } else {
                // 下载中：等 dl.check() 出结果（成功时 embed_update 里已把 local_path 置上、写记录、弹 dl-success）
                let (downloading, local_ready) = match &self.song_overlay {
                    Some(song) => (song.embed_downloading(), song.embed_local_path().is_some()),
                    None => (false, false),
                };
                if !downloading {
                    self.pending_download = 0;
                    self.pending_download_key = None;
                    // 下载结束就丢掉这个临时浮层：成功时它 load_tuple 建的预览音乐也跟着一起停掉
                    self.song_overlay = None;
                    self.song_overlay_key = None;
                    for list in self.tabs.iter_mut() {
                        list.view.stop_preview();
                    }
                    if local_ready {
                        s.reload_local_charts();
                        self.sync_local(s);
                        self.start_game(s, false)?;
                    }
                }
            }
        }
        // 官方演出视频下载中用户换歌 / 换 tab：停止等待（后台下载继续，回到该曲仍可复用）
        if self.official_video_task.is_some() && self.official_video_key.as_deref() != cur_key.as_deref() {
            self.official_video_task = None;
            self.official_video_key = None;
        }
        // 官方演出视频下载完成 → 直接接着开打（失败则提示并跳过演出继续进游戏）
        let official_video_done = if let Some(task) = &mut self.official_video_task {
            task.take()
        } else {
            None
        };
        if let Some(res) = official_video_done {
            self.official_video_task = None;
            let key = self.official_video_key.take();
            match res {
                Ok(()) => {
                    self.official_video_skip = None;
                    if key.is_some() && key == cur_key {
                        self.start_game(s, false)?;
                    }
                }
                Err(err) => {
                    if let Some(k) = key.clone() {
                        self.official_video_skip = Some(k);
                    }
                    show_error(err.context("下载官方演出视频失败"));
                    if key.is_some() && key == cur_key {
                        self.start_game(s, false)?;
                    }
                }
            }
        }
        if let Some(task) = &mut self.play_task {
            if let Some(res) = poll_future(task.as_mut()) {
                self.play_task = None;
                match res {
                    Ok(scene) => {
                        // 加载页构造好就立刻交给场景栈（加载本身在加载页里做，不再在选谱页上等）
                        self.pending_scene = Some(match scene {
                            NextScene::Replace(sc) => NextScene::Overlay(sc),
                            x => x,
                        });
                    }
                    Err(err) => {
                        show_error(err);
                    }
                }
            }
        }

        // 浮层状态要在 embed_update 之后再取：这一帧里菜单刚关掉 / 刚点开侧栏，冻结与否要跟着最新状态走
        let overlay_active = self.song_overlay.as_ref().is_some_and(|it| it.overlay_active());
        // 已经按下「开始」、正在加载 / 过场 / 等场景栈接管：轮盘也冻结，
        // 否则选谱页的试听音频会在加载期间又自己响起来（和游戏音乐叠在一起）
        let starting = self.play_task.is_some() || self.pending_scene.is_some() || self.pending_download > 0 || self.official_video_task.is_some();
        self.tabs.selected_mut().view.can_refresh = (!is_local || self.current_fav_index.is_some()) && !is_phigros;
        if overlay_active || starting {
            // 详情浮层（侧栏 / 菜单 / 弹窗）打开或正在进游戏时冻结曲绘轮盘：不让滚轮 / 拖动换歌
            let _ = prpr::judge::take_wheel();
        } else if self.tabs.selected_mut().view.update(t)? {
            if is_local {
                if let Some(index) = self.current_fav_index {
                    let data = get_data();
                    let uuid = data.collection_uuids()[index];
                    let col = data.collection_by_index(index);
                    if let Some(col_id) = col.id {
                        if !data.config.offline_mode {
                            self.sync_fav_task = Some(Task::new(async move {
                                let resp: Collection = recv_raw(Client::get(format!("/collection/{col_id}"))).await?.json().await?;
                                Ok(Some(resp))
                            }));
                        }
                    } else {
                        let charts = col.charts.clone();
                        self.refresh_local_fav_task = Some(Task::new(async move {
                            let mut ids_str = String::new();
                            for chart in &charts {
                                if let Some(id) = chart.id() {
                                    ids_str.push_str(&id.to_string());
                                    ids_str.push(',');
                                }
                            }
                            let mut updated = charts;
                            if !ids_str.is_empty() {
                                ids_str.pop();
                                let resp: Vec<Chart> = recv_raw(Client::get(format!("/chart/multi-get?ids={ids_str}"))).await?.json().await?;
                                let mut id_to_chart = HashMap::new();
                                for chart in resp {
                                    id_to_chart.insert(chart.id, chart);
                                }
                                for chart in &mut updated {
                                    if let Some(id) = chart.id() {
                                        if let Some(info) = id_to_chart.get(&id) {
                                            chart.info = Some(Box::new(ChartRefChartInfo::from_chart(info)));
                                        }
                                    }
                                }
                            }
                            Ok((uuid, updated))
                        }));
                    }
                }
            } else {
                self.reload_current_tab();
            }
        }
        if let Some(song_id) = self.tabs.selected_mut().view.take_sp_request() {
            self.pgr_enter_sp(&song_id, t);
        }
        if self.tabs.selected_mut().view.need_update() {
            s.reload_local_charts();
            self.sync_local(s);
        }
        // 融合页里点了「开始（播放键）」：直接开打
        if self.tabs.selected().view.play_requested {
            self.tabs.selected_mut().view.play_requested = false;
            self.start_game(s, true)?;
        }
        #[cfg(target_os = "windows")]
        let search_before = self.search_str.clone();
        #[cfg(target_os = "windows")]
        let search_done = self.poll_search_native();
        #[cfg(not(target_os = "windows"))]
        let search_done = self.poll_search_inline();
        // 本地列表边打字边过滤（不用等回车）；在线列表仍按回车刷新，避免请求刷屏
        #[cfg(target_os = "windows")]
        if is_local && self.search_str != search_before {
            self.sync_local(s);
        }
        if search_done {
            // 回车结束内联搜索后，和原来 request_input 确认后一样刷新列表
            if is_local {
                self.sync_local(s);
            } else if is_xcsim {
                self.current_page = 0;
                self.load_xcsim();
            } else if is_loc_srv {
                self.current_page = 0;
                self.load_loc_srv();
            } else if is_phigros {
                self.current_page = 0;
                self.load_phigros();
            } else {
                self.current_page = 0;
                self.load_online();
            }
        }
        if let Some((id, text)) = take_input() {
            if id == "search" {
                self.search_str = text;
                self.search_selected = false;
                if is_local {
                    self.sync_local(s);
                } else if is_xcsim {
                    self.current_page = 0;
                    self.load_xcsim();
                } else if is_loc_srv {
                    self.current_page = 0;
                    self.load_loc_srv();
                } else if is_phigros {
                    self.current_page = 0;
                    self.load_phigros();
                } else {
                    self.current_page = 0;
                    self.load_online();
                }
            } else if id == "modify_aspect" {
                self.modify_aspect = text;
            } else if id == "xcsim_username" {
                self.finish_search();
                self.xcsim_login_username = text;
                self.xcsim_login_step = 1;
                request_input("xcsim_password", InputBox::new().mode(inputbox::InputMode::Password).prompt(tl!("xcsim-password-prompt")));
            } else if id == "xcsim_password" {
                let username = std::mem::take(&mut self.xcsim_login_username);
                self.xcsim_login_step = 0;
                let password = text;
                self.xcsim_login_task = Some(Task::new(async move {
                    crate::xcsim::login(&username, &password).await
                }));
            } else if id == "xcsim_server_download" {
                let data = crate::get_data_mut();
                if text.is_empty() {
                    data.xcsim_download_url = None;
                } else {
                    data.xcsim_download_url = Some(text);
                }
                let _ = crate::save_data();
                show_message(tl!("xcsim-download-updated")).ok();
            } else if id == "new_chapter" {
                let name = text.trim().to_string();
                if name.is_empty() {
                    show_message("章节名称不能为空").error();
                } else if let Err(err) = crate::censor::check_text(&name) {
                    show_message(err.to_string()).error();
                } else {
                    let mut charts: Vec<String> = self
                        .tabs
                        .selected()
                        .view
                        .multi_select
                        .clone()
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|it| it.find_local_path().ok().flatten().map(|p| p.into_owned()))
                        .collect();
                    charts.sort();
                    charts.dedup();
                    if charts.is_empty() {
                        show_message("所选谱面不在本地，无法创建章节").warn();
                    } else {
                        get_data_mut().user_chapters.push(crate::data::UserChapter::new(name, charts));
                        let _ = save_data();
                        show_message("章节已创建").ok();
                        self.tabs.selected_mut().view.multi_select = None;
                        self.creating_chapter = false;
                        self.next_page = Some(NextPage::Pop);
                    }
                }
            } else if id == "new_fav" {
                if text.is_empty() {
                    use crate::page::favorites::{tl as ftl, L10N_LOCAL};
                    show_message(ftl!("name-empty")).error();
                } else if let Err(err) = crate::censor::check_text(&text) {
                    show_message(err.to_string()).error();
                } else {
                    let charts_view = &mut self.tabs.selected_mut().view;
                    if let Some(mut selected) = charts_view.multi_select.clone() {
                        self.multi_create_fav_task = Some(Task::new(async move {
                            let mut ids_str = String::new();
                            for chart in &selected {
                                if let Some(id) = chart.id() {
                                    ids_str.push_str(&id.to_string());
                                    ids_str.push(',');
                                }
                            }
                            if !ids_str.is_empty() {
                                ids_str.pop();
                                let resp: Vec<Chart> = recv_raw(Client::get(format!("/chart/multi-get?ids={ids_str}"))).await?.json().await?;
                                let mut id_to_chart = HashMap::new();
                                for chart in resp {
                                    id_to_chart.insert(chart.id, Box::new(chart));
                                }
                                for chart in &mut selected {
                                    if let Some(id) = chart.id() {
                                        chart.info = Some(Box::new(ChartRefChartInfo::from_chart(id_to_chart.get(&id).unwrap())));
                                    }
                                }
                            }
                            Ok(CreateFavorite {
                                name: text,
                                charts: selected,
                            })
                        }));
                    }
                }
            } else {
                return_input(id, text);
            }
        }
        if let Some(task) = &mut self.multi_create_fav_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => show_error(err),
                    Ok(result) => {
                        self.tabs.selected_mut().view.multi_select = None;
                        let data = get_data_mut();
                        let mut col = LocalCollection::new(result.name);
                        col.charts = result.charts;
                        data.push_collection(col)?;
                        let _ = save_data();
                        show_message(tl!("fav-created")).ok();
                        self.current_fav_index = Some(data.collection_uuids().len() - 1);
                        self.sync_local(s);
                    }
                }
                self.multi_create_fav_task = None;
            }
        }
        if self.delete_multi.swap(false, Ordering::Relaxed) {
            let selected = self.tabs.selected_mut().view.multi_select.take().unwrap();
            let selected = selected.into_iter().collect::<HashSet<_>>();
            let data = get_data_mut();
            let mut local_paths = HashSet::new();
            for chart in &selected {
                if let Some(path) = chart.find_local_path()? {
                    match std::fs::remove_dir_all(format!("{}/{path}", dir::charts()?)) {
                        Ok(_) => {}
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                        Err(err) => return Err(err.into()),
                    }
                    local_paths.insert(path);
                }
            }
            data.charts.retain(|it| !local_paths.contains(it.local_path.as_str()));
            let _ = save_data();
            show_message(tl!("multi-deleted")).ok();
            s.reload_local_charts();
            self.sync_local(s);
        }
        if self.order_meta_menu.changed() {
            match self.order_meta_menu.selected() {
                0 => {
                    self.need_show_order_menu = true;
                }
                1 => {
                    self.order_rev = !self.order_rev;
                    self.update_order_meta_menu_options();
                    self.order_meta_menu.set_selected(usize::MAX);
                    self.on_order_update(s);
                }
                _ => {}
            }
        }
        if self.order_menu.changed() {
            self.current_order = self.order_menu_options[self.order_menu.selected()];
            self.order_rev = matches!(self.current_order, ChartOrder::Default | ChartOrder::Rating);
            self.order_meta_menu.set_selected(usize::MAX);
            self.update_order_meta_menu_options();
            self.on_order_update(s);
        }
        if self.multi_operation_menu.changed() {
            let charts_view = &mut self.tabs.selected_mut().view;
            let selected = charts_view.multi_select.as_mut().unwrap();
            match self.multi_operation_options[self.multi_operation_menu.selected()] {
                "multi-download" => {
                    self.multi_operation_menu.dismiss(t);
                    let remote_charts = self.remote_charts.as_ref();
                    let mut queue = Vec::new();
                    for chart_ref in selected.iter() {
                        if chart_ref.find_local_path().ok().flatten().is_none() {
                            if let Some(remote_charts) = remote_charts {
                                if let Some(chart) = remote_charts.iter().find(|c| Some(c.id) == chart_ref.id()) {
                                    queue.push((chart.to_info(), chart.clone()));
                                }
                            }
                        }
                    }
                    if queue.is_empty() {
                        show_message(tl!("multi-download-all-exists")).ok();
                    } else {
                        self.batch_download_total = queue.len();
                        self.batch_download_progress.store(0, Ordering::Relaxed);
                        self.batch_download_queue = Some(queue);
                        self.start_next_batch_download();
                    }
                }
                "multi-export" => {
                    self.multi_operation_menu.dismiss(t);
                    let mut paths = Vec::with_capacity(selected.len());
                    let mut non_existent = Vec::new();
                    for chart in selected {
                        match chart.find_local_path()? {
                            Some(path) => paths.push(path.into_owned()),
                            None => {
                                let mut charts = charts_view.charts.as_ref().unwrap().iter().filter_map(|it| it.chart.as_ref());
                                non_existent.push(charts.find(|it| &it.to_bare_ref() == chart).unwrap().info.name.clone());
                            }
                        }
                    }
                    if !non_existent.is_empty() {
                        Dialog::simple(tl!("multi-export-no-file", "charts" => non_existent.join(", "))).show();
                    } else {
                        self.export_paths = Some(paths);
                        request_export(format!("Phira-Vrenxz-export-{}.zip", chrono::Local::now().format("%Y%m%d-%H%M%S")));
                    }
                }
                "multi-create-fav" => {
                    self.multi_operation_menu.dismiss(t);
                    self.finish_search();
                    request_input("new_fav", InputBox::new());
                }
                "multi-manage-fav" => {
                    if let Some(options) = self.get_move_fav_menu_options() {
                        self.need_show_manage_fav_menu = true;
                        self.manage_fav_menu.set_options(options);
                        self.multi_operation_menu.set_selected(usize::MAX);
                    } else {

                    }
                }
                "multi-delete" => {
                    self.multi_operation_menu.dismiss(t);
                    confirm_dialog(ttl!("del-confirm"), tl!("multi-delete-confirm", "count" => selected.len()), self.delete_multi.clone());
                }
                _ => {}
            }
        }
        if self.multi_select_menu.changed() {
            let charts_view = &mut self.tabs.selected_mut().view;
            let sel = charts_view.multi_select.as_mut().unwrap();
            let charts = charts_view.charts.as_ref().unwrap();
            match self.multi_select_menu.selected() {
                0 => {
                    sel.clear();
                    sel.extend(charts.iter().filter_map(|it| it.chart.as_ref()).map(ChartItem::to_bare_ref));
                }
                1 => {
                    let old_sel = mem::take(sel).into_iter().collect::<HashSet<_>>();
                    for chart in charts {
                        if let Some(chart) = &chart.chart {
                            let r = chart.to_bare_ref();
                            if !old_sel.contains(&r) {
                                sel.push(r);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if self.manage_fav_menu.changed() {
            let (uuid, all_in_fav) = self.manage_fav_menu_options[self.manage_fav_menu.selected()];
            self.manage_fav_menu.set_selected(usize::MAX);
            let add = !all_in_fav;
            let mut charts = self.tabs.selected().view.multi_select.as_ref().unwrap().clone();
            self.manage_fav_pre_task = Some(Task::new(async move {
                if add {
                    let mut ids_str = String::new();
                    for chart in &charts {
                        if let Some(id) = chart.id() {
                            ids_str.push_str(&id.to_string());
                            ids_str.push(',');
                        }
                    }
                    if !ids_str.is_empty() {
                        ids_str.pop();
                        let resp: Vec<Chart> = recv_raw(Client::get(format!("/chart/multi-get?ids={ids_str}"))).await?.json().await?;
                        let mut id_to_chart = HashMap::new();
                        for chart in resp {
                            id_to_chart.insert(chart.id, chart);
                        }
                        for chart in &mut charts {
                            if let Some(id) = chart.id() {
                                if let Some(info) = id_to_chart.get(&id) {
                                    chart.info = Some(Box::new(ChartRefChartInfo::from_chart(info)));
                                }
                            }
                        }
                    }
                }
                Ok(ManageFavorite { uuid, charts, add })
            }));
        }
        if JUST_LOADED_TOS.fetch_and(false, Ordering::Relaxed) {
            check_read_tos_and_policy(false, false);
        }
        let list = self.tabs.selected_mut();
        let view = &mut list.view;
        if let Some((from, to)) = view.take_movement() {
            if self.current_order != ChartOrder::Default && self.current_fav_index.is_none() {
                show_message(tl!("order-update-failed-sort")).error();
                return Ok(());
            }
            let data = get_data_mut();
            if let Some(index) = self.current_fav_index {
                let uuid = data.collection_uuids()[index];
                let mut col = data.collection_info(&uuid).as_ref().clone();
                let online = col.id.is_some();
                let chart = col.charts.remove(from);
                col.charts.insert(to, chart);
                data.set_collection_info(&uuid, col)?;
                let _ = save_data();
                if online && !data.config.offline_mode {
                    if let Some(task) = FavoritesPage::sync_to_cloud_task(index, false) {
                        self.sync_fav_task = Some(task);
                    }
                }
            } else {
                if self.order_rev {
                    let chart = data.charts.remove(data.charts.len() - from - 1);
                    data.charts.insert(data.charts.len() - to, chart);
                } else {
                    let chart = data.charts.remove(from);
                    data.charts.insert(to, chart);
                }
                let _ = save_data();
                s.reload_local_charts();
            }
            show_message(tl!("order-updated")).ok();
        }
        view.allow_edit(
            list.ty == ChartListType::Local
                && self.search_str.is_empty()
                && self.chapter_filter.is_none()
                && self.current_fav_index.is_none_or(|it| get_data().collection_by_index(it).is_owned()),
        );

        if let Some(task) = &mut self.refresh_local_fav_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => show_error(err),
                    Ok((uuid, charts)) => {
                        let data = get_data();
                        let mut col = data.collection_info(&uuid).as_ref().clone();
                        col.charts = charts;
                        data.set_collection_info(&uuid, col)?;
                        let _ = save_data();
                        show_message(tl!("fav-synced")).ok();
                        self.sync_local(s);
                    }
                }
                self.refresh_local_fav_task = None;
            }
        }
        if let Some(task) = &mut self.sync_fav_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => show_error(err.context(tl!("fav-sync-failed"))),
                    Ok(Some(col)) => {
                        let data = get_data();
                        let uuid = data.collection_uuids()[self.current_fav_index.unwrap()];
                        let local = data.collection_info(&uuid);
                        data.set_collection_info(&uuid, local.merge(&col))?;
                        let _ = save_data();
                        show_message(tl!("fav-synced")).ok();
                        self.sync_local(s);
                    }
                    Ok(None) => {
                        use crate::page::favorites::{tl as ftl, L10N_LOCAL};
                        confirm_dialog(ftl!("sync-to-cloud"), ftl!("sync-outdated"), self.force_sync_to_cloud.clone());
                    }
                }
                self.sync_fav_task = None;
            }
        }
        if self.force_sync_to_cloud.swap(false, Ordering::SeqCst) {
            if let Some(index) = self.current_fav_index {
                if let Some(task) = FavoritesPage::sync_to_cloud_task(index, true) {
                    self.sync_fav_task = Some(task);
                }
            }
        }
        if let Some(config) = take_export() {
            fn export_inner(paths: Vec<String>, output: File, progress: Arc<AtomicU32>) -> Result<()> {
                let charts = dir::charts()?;
                let mut zip = zip::ZipWriter::new(BufWriter::new(output));
                let options = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored)
                    .unix_permissions(0o755)
                    .last_modified_time(chrono::Utc::now().naive_utc().try_into().unwrap_or_default());
                for (i, name) in paths.iter().enumerate() {
                    zip.start_file(format!("{name}.zip"), options)?;
                    let mut chart_bytes = Vec::new();
                    compress_folder(Path::new(&format!("{charts}/{name}")), &mut Cursor::new(&mut chart_bytes))?;
                    zip.write_all(&chart_bytes)?;
                    progress.store(i as u32 + 1, Ordering::Relaxed);
                }

                zip.start_file("export.json", options.compression_method(zip::CompressionMethod::Deflated))?;
                let info = ExportInfo {
                    exported_at: Utc::now(),
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                };
                serde_json::to_writer(&mut zip, &info)?;

                zip.finish()?;
                Ok(())
            }

            match config {
                Err(err) => show_error(err.into()),
                Ok(config) => {
                    if let Some(paths) = self.export_paths.take() {
                        self.export_total = paths.len();
                        let (tx, rx) = mpsc::sync_channel(1);
                        let progress = self.export_progress.clone();
                        progress.store(0, Ordering::SeqCst);
                        std::thread::spawn(move || {
                            let result = export_inner(paths, config.file, progress);
                            if result.is_err() {
                                if let Err(err) = (config.deleter)() {
                                    warn!("failed to delete export file: {:?}", err);
                                }
                            }
                            let _ = tx.send(result);
                        });
                        self.export_task = Some(rx);
                    }
                }
            }
        }
        if let Some(rx) = &mut self.export_task {
            match rx.try_recv() {
                Ok(Err(err)) => {
                    show_error(err);
                    self.export_task = None;
                }
                Ok(Ok(())) => {
                    resolve_export();
                    self.tabs.selected_mut().view.multi_select = None;
                    self.export_task = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    show_error(Error::msg("Export thread panicked"));
                    self.export_task = None;
                }
            }
        }
        if let Some(task) = &mut self.manage_fav_pre_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => show_error(err),
                    Ok(ManageFavorite { uuid, charts, add }) => {
                        let data = get_data();
                        let col = data.collection_info(&uuid).as_ref().clone();
                        match col.update(uuid, &charts, add) {
                            CollectionUpdate::Unchanged => {}
                            CollectionUpdate::Updated { sync_task, add } => {
                                if let Some(task) = sync_task {
                                    self.manage_fav_task = Some(task);
                                } else if add {
                                    show_message(tl!("multi-added-to-fav")).duration(1.).ok();
                                } else {
                                    show_message(tl!("multi-removed-from-fav")).duration(1.).ok();
                                }
                            }
                        }
                        let _ = save_data();
                        if self.current_fav_index.is_some_and(|it| data.collection_uuids()[it] == uuid) {
                            self.manage_fav_menu.dismiss(s.t);
                            self.multi_operation_menu.dismiss(s.t);
                            self.tabs.selected_mut().view.multi_select = None;
                            self.sync_local(s);
                        } else {
                            let options = self.get_move_fav_menu_options().unwrap();
                            self.manage_fav_menu.set_options(options);
                        }
                    }
                }
                self.manage_fav_pre_task = None;
            }
        }
        if let Some(task) = &mut self.manage_fav_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => {
                        show_error(err);
                    }
                    Ok((col, added)) => {
                        let data = get_data();
                        if let Some(uuid) = data.collection_uuids().iter().find(|it| data.collection_info(it).id == Some(col.id)) {
                            let uuid = *uuid;
                            let local = data.collection_info(&uuid);
                            data.set_collection_info(&uuid, local.merge(&col))?;
                        }
                        if added {
                            show_message(tl!("multi-added-to-fav")).ok();
                        } else {
                            show_message(tl!("multi-removed-from-fav")).ok();
                        }
                    }
                }
                self.manage_fav_task = None;
            }
        }

        Ok(())
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        self.check_fav_page(s);

        let t = s.t;
        let full = ui.screen_rect();
        let lay = SelLayout::new(full);
        let chosen = self.tabs.selected().ty;
        let icons = self.icons.clone();
        let user = get_data().me.as_ref().map(|me| (me.name.clone(), me.rks));
        let order_label: String = self.current_order.label().into_owned();
        let mut tab_menu_anchor = Rect::new(0., 0., 0., 0.);

        // 触摸占位：这些区域不交给选谱列表（与下面绘制同一套参考图坐标）
        self.back_rect = lay.rect_lt(0., 6., 215., 161.);
        self.chrome_rects = vec![
            lay.rect_lt(0., 0., 220., 168.),
            lay.rect_lt(463., 11., 1280., 143.),
            lay.rect_lt(1267., 12., 1671., 70.),
            lay.rect_lt(445., 148., 1001., 216.),
            lay.rect_lt(1991., 18., 2560., 154.),
            lay.rect_lt(1639., 184., 2560., 278.),
            lay.rect_lt(1090., 976., 2132., 1112.),
            lay.rect_lt(1249., 73., 1653., 131.),
        ];
        if self.course_selection.is_some() {
            // 课题面板区域不让选谱列表接管触摸（列表只在左半边可点/拖动）
            self.chrome_rects.extend([
                lay.rect_lt(1131., 330., 2305., 955.),  // 曲绘区域（课题面板叠在上面，不让列表接管触摸）
                lay.rect_lt(1147., 738., 1333., 898.),  // UNDO
                lay.rect_lt(1287., 724., 2206., 910.),  // 黑板
                lay.rect_lt(2243., 1156., 2560., 1356.), // 播放卡
                lay.rect_lt(1090., 1136., 2100., 1226.), // 课题 HP 设置条
            ]);
        }

        s.render_fader(ui, |ui| {
            // ===== 1) 白色背景 + 斜向列表前景 =====
            {
                let view = &mut self.tabs.selected_mut().view;
                view.render_fullscreen_bg(ui, full, t);
                // 背景上叠主页同款穹顶特效（TriGrid + 辉光，铺满整屏、不带飘动粒子），画在列表/面板下面
                self.backdrop.draw_dome_full(ui, t, 1.0);
                view.render(ui, full, t);
            }

            crate::charts_view::with_songselect_ui(|tex| {
                // ===== 2) 左上返回块 =====
                let back_r = lay.rect_lt(0., 6., 215., 161.);
                crate::charts_view::draw_songselect_back(ui, back_r);

                // ===== 3) 顶部工具栏：排序方式 / 导入 / 随机 / 设置 =====
                let tb = lay.rect_lt(463., 11., 1280., 143.);
                crate::charts_view::draw_toolbar_bg(ui, tb);
                let sr = lay.rect_lt(936., 45., 1109., 108.);
                crate::charts_view::draw_songselect_slashes(ui, sr);

                // 排序（当前排序方式）
                let order_area = lay.rect_lt(505., 32., 640., 122.);
                self.order_btn.build(ui, t, order_area, |ui, _| {
                    let ir = lay.rect_lt(520., 82., 557., 109.);
                    ui.fill_rect(ir, (*tex.icon_sort, ir, ScaleType::Fit, WHITE));
                    ui.text(crate::tr!("排序方式"))
                        .pos(lay.lx(520.), lay.ty(49.5))
                        .anchor(0., 0.5)
                        .no_baseline()
                        .size(lay.em(23.))
                        .color(semi_white(0.72))
                        .draw();
                    ui.text(&order_label)
                        .pos(lay.lx(569.), lay.ty(95.))
                        .anchor(0., 0.5)
                        .no_baseline()
                        .max_width(68. * lay.csx)
                        .size(lay.em(30.))
                        .color(WHITE)
                        .draw();
                });
                if self.need_show_order_meta_menu {
                    self.need_show_order_meta_menu = false;
                    self.order_meta_menu
                        .set_auto_adjust(Some(ui.screen_rect().nonuniform_feather(-0.03, -0.05)));
                    if chosen == ChartListType::Local {
                        self.order_menu_options = vec![ChartOrder::Default, ChartOrder::Name, ChartOrder::Difficulty];
                    } else {
                        self.order_menu_options =
                            vec![ChartOrder::Default, ChartOrder::Rating, ChartOrder::Name, ChartOrder::Difficulty];
                    }
                    self.order_meta_menu.set_bottom(false);
                    self.order_meta_menu.set_auto_dismiss(false);
                    self.update_order_meta_menu_options();
                    self.order_meta_menu.set_selected(usize::MAX);
                    self.order_meta_menu
                        .show(ui, t, Rect::new(order_area.x, order_area.bottom() + 0.008, 0.26, 0.22));
                }

                // 导入（仅本地列表；多选时隐藏；离线渲染干净谱面库时隐藏）
                if !self.render_clean && chosen == ChartListType::Local && self.tabs.selected().view.multi_select.is_none() {
                    let imp_area = lay.rect_lt(828., 32., 905., 122.);
                    self.import_btn.build(ui, t, imp_area, |ui, _| {
                        let ir = lay.rect_lt(843., 45., 886., 79.);
                        ui.fill_rect(ir, (*tex.icon_import, ir, ScaleType::Fit, WHITE));
                        ui.text(crate::tr!("导入"))
                            .pos(lay.lx(844.), lay.ty(98.))
                            .anchor(0., 0.5)
                            .no_baseline()
                            .size(lay.em(22.))
                            .color(WHITE)
                            .draw();
                    });
                } else {
                    self.import_btn.invalidate();
                }

                // 随机（随机抽一首）
                if self.tabs.selected().view.multi_select.is_none() {
                    let rnd_area = lay.rect_lt(978., 32., 1072., 124.);
                    self.random_btn.build(ui, t, rnd_area, |ui, _| {
                        let ir = lay.rect_lt(994., 45., 1048., 81.);
                        ui.fill_rect(ir, (*tex.icon_random, ir, ScaleType::Fit, WHITE));
                        ui.text(crate::tr!("随机"))
                            .pos(lay.lx(998.), lay.ty(100.5))
                            .anchor(0., 0.5)
                            .no_baseline()
                            .size(lay.em(23.))
                            .color(WHITE)
                            .draw();
                    });
                } else {
                    self.random_btn.invalidate();
                }

                // 设置
                {
                    let set_area = lay.rect_lt(1144., 32., 1236., 124.);
                    self.settings_btn.build(ui, t, set_area, |ui, _| {
                        let ir = lay.rect_lt(1159., 44., 1200., 82.);
                        ui.fill_rect(ir, (*tex.icon_settings, ir, ScaleType::Fit, WHITE));
                        ui.text(crate::tr!("设置"))
                            .pos(lay.lx(1159.), lay.ty(102.))
                            .anchor(0., 0.5)
                            .no_baseline()
                            .size(lay.em(22.))
                            .color(WHITE)
                            .draw();
                    });
                }

                // ===== 4) 「本地 / 分类」切换条 =====
                if !self.render_clean {
                    let lb = lay.rect_lt(1267., 12., 1671., 70.);
                    self.tab_title_btn.set(ui, lb);
                    tab_menu_anchor = Rect::new(lb.x, lb.bottom() + 0.012, 0.24, 0.30);
                    crate::charts_view::draw_local_bg(ui, lb);
                    let fr = lay.rect_lt(1346., 32., 1375., 51.);
                    ui.fill_rect(fr, (*tex.icon_filter, fr, ScaleType::Fit, WHITE));
                    let tab_title = match &self.chapter_filter {
                        Some(cv) => cv.name.clone(),
                        None if self.creating_chapter => "创建章节 · 选择谱面".to_string(),
                        None => self.tabs.selected_title(),
                    };
                    let tab_title_size = crate::charts_view::fit_text_size(ui, &tab_title, lay.em(29.), 250. * lay.csx);
                    ui.text(&tab_title)
                        .pos(lay.lx(1528.5), lay.ty(43.))
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(tab_title_size)
                        .color(WHITE)
                        .draw();
                }

                // ===== 4.2) 「课题模式」切换条（与谱面库一体：点一下进/退课题面板）=====
                if !self.render_clean {
                    let cb = lay.rect_lt(1249., 73., 1653., 131.);
                    self.course_tab_btn.build(ui, t, cb, |ui, _| {
                        crate::charts_view::draw_local_bg(ui, cb);
                        ui.text(crate::tr!("课题模式"))
                            .pos(lay.lx(1452.5), lay.ty(102.5))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .max_width(300. * lay.csx)
                            .size(lay.em(29.))
                            .color(WHITE)
                            .draw();
                    });
                }

                // ===== 4.5) 在线谱面筛选（Phira 榜单：标签 / 定数区间 / 只看我的 / 未审核 / 稳定请求）=====
                if matches!(
                    chosen,
                    ChartListType::Ranked | ChartListType::Special | ChartListType::Unstable
                ) {
                    let fb = lay.rect_lt(1700., 12., 1960., 70.);
                    self.filter_btn.build(ui, t, fb, |ui, _| {
                        crate::charts_view::draw_local_bg(ui, fb);
                        let fr = lay.rect_lt(1732., 32., 1761., 51.);
                        ui.fill_rect(fr, (*tex.icon_filter, fr, ScaleType::Fit, WHITE));
                        ui.text(crate::tr!("筛选"))
                            .pos(lay.lx(1858.), lay.ty(43.))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(lay.em(29.))
                            .color(WHITE)
                            .draw();
                    });
                } else {
                    self.filter_btn.invalidate();
                }

                // ===== 5) 搜索框（含文字 / 选区 / 原生光标 / 关闭 / XCSim 登录）=====
                if !self.render_clean {
                    let sbox = lay.rect_lt(445., 148., 1001., 216.);
                    self.search_rect = sbox;
                    self.search_btn.build(ui, t, sbox, |ui, _| {
                        crate::charts_view::draw_searchbox(ui, sbox);
                    });

                    let has_text = !self.search_str.is_empty();
                    let sz = lay.em(30.);
                    // 字形高度（ui 单位）：glyph_px / (W/2) = 0.08*(size-0.04)
                    let th = 0.08 * (sz - 0.04);
                    let text_x = lay.lx(511.);
                    let text_y = lay.ty(183.);
                    let max_w = (lay.lx(918.) - text_x).max(0.02);
                    if has_text {
                        let hit = lay.rect_lt(928., 152., 994., 212.);
                        let cr = lay.rect_lt(936., 160., 986., 204.);
                        ui.fill_rect(cr, (*icons.close, cr, ScaleType::Fit, WHITE));
                        self.search_clr_btn.set(ui, hit);
                    } else {
                        self.search_clr_btn.invalidate();
                    }
                    if self.search_active && self.search_selected && has_text {
                        let tw = ui.text(&self.search_str).size(sz).measure().w.min(max_w);
                        ui.fill_rect(
                            Rect::new(text_x, text_y - th * 0.62, tw, th * 1.24),
                            Color::new(0.3, 0.55, 1., 0.35),
                        );
                    }
                    let native_caret = cfg!(target_os = "windows") && self.search_active;
                    // 激活时不再显示占位字（光标由下面画出，点一下立刻有反馈）
                    let (display, color) = if self.search_active && !native_caret {
                        (format!("{}|", self.search_str), semi_white(0.95))
                    } else if has_text {
                        (self.search_str.clone(), semi_white(0.95))
                    } else if self.search_active {
                        (String::new(), semi_white(0.95))
                    } else {
                        ("搜索.....".to_string(), semi_white(0.45))
                    };
                    if !display.is_empty() {
                        ui.text(&display)
                            .pos(text_x, text_y)
                            .anchor(0., 0.5)
                            .no_baseline()
                            .size(sz)
                            .color(color)
                            .max_width(max_w)
                            .draw();
                    }
                    // Windows：光标 / 选区来自系统输入点，按当前字号画回搜索框里
                    #[cfg(target_os = "windows")]
                    if self.search_active {
                        let sel = crate::native_edit::selection("library_search");
                        let chars: Vec<char> = self.search_str.chars().collect();
                        let nchars = chars.len();
                        let w_of = |ui: &mut Ui, upto: usize| -> f32 {
                            let s: String = chars.iter().take(upto.min(nchars)).collect();
                            if s.is_empty() {
                                0.
                            } else {
                                ui.text(s).size(sz).measure().w.min(max_w)
                            }
                        };
                        match sel {
                            Some((a, b)) if a < b && nchars > 0 => {
                                let a = a.min(nchars);
                                let b = b.min(nchars);
                                let x0 = w_of(ui, a);
                                let x1 = w_of(ui, b);
                                if x1 > x0 {
                                    ui.fill_rect(
                                        Rect::new(text_x + x0, text_y - th * 0.62, x1 - x0, th * 1.24),
                                        Color::new(0.36, 0.60, 1.0, 0.45),
                                    );
                                }
                            }
                            _ => {
                                if (t * 2.).fract() <= 0.7 {
                                    let caret = sel.map_or(nchars, |(a, _)| a.min(nchars));
                                    let x = w_of(ui, caret);
                                    ui.fill_rect(
                                        Rect::new(text_x + x + 0.002, text_y - th * 0.62, 0.0026, th * 1.24),
                                        WHITE,
                                    );
                                }
                            }
                        }
                    }

                    if chosen == ChartListType::XCSim && !crate::xcsim::is_logged_in() {
                        self.xcsim_login_btn.render_text(
                            ui,
                            lay.rect_lt(445., 222., 620., 268.),
                            t,
                            tl!("xcsim-login"),
                            0.3,
                            false,
                        );
                    } else {
                        self.xcsim_login_btn.invalidate();
                    }
                }

                // ===== 6) 右上用户信息（黑牌 + 斜切头像 + 名字 + RKS 白标）=====
                {
                    let up = lay.rect_lt(1991., 28., 2560., 146.);
                    crate::charts_view::draw_user_plate(ui, up);
                    // 头像位：设计稿 PSD 图层 14 的白色斜切平行四边形
                    // （顶边 2226..2446 @ y=18 / 底边 2190..2410 @ y=154，压在黑牌上面）
                    let aq = [(2225.5, 18.), (2445.5, 18.), (2189.5, 154.), (2409.5, 154.)];
                    let aq_s: Vec<(f32, f32)> = aq.iter().map(|&(x, y)| (lay.lx(x), lay.ty(y))).collect();
                    let aq_path = crate::charts_view::poly_path_screen(&aq_s);
                    ui.fill_path(&aq_path, WHITE);
                    // 玩家头像：PV 服账号优先用服务器存的自定义头像，官方账号走官方接口；
                    // 还没拿到 / 没设过头像时先留白块（与设计稿一致）。
                    let avatar: Option<SafeTexture> = match get_data().me.as_ref() {
                        Some(me) => {
                            if get_data().local_account {
                                match me.pv_avatar.as_deref().and_then(UserManager::pv_avatar) {
                                    Some(Ok(tex)) => Some(tex),
                                    _ => None,
                                }
                            } else {
                                match UserManager::opt_avatar(me.id, &icons.user) {
                                    Ok(v) => v,
                                    Err(_) => None,
                                }
                            }
                        }
                        None => None,
                    };
                    if let Some(av) = avatar {
                        // 按头像位局部宽高比（顶边长 220 : 高 136）居中裁源图，再整张斜切铺进四边形，不拉伸变形
                        let tex_ratio = av.width() / av.height().max(1.);
                        let target = 220. / 136.;
                        let (ux, uy, uw, uh) = if tex_ratio > target {
                            let nw = target / tex_ratio;
                            ((1. - nw) / 2., 0., nw, 1.)
                        } else {
                            let nh = tex_ratio / target;
                            (0., (1. - nh) / 2., 1., nh)
                        };
                        let quad = [
                            Vec2::new(aq_s[0].0, aq_s[0].1),
                            Vec2::new(aq_s[1].0, aq_s[1].1),
                            Vec2::new(aq_s[2].0, aq_s[2].1),
                            Vec2::new(aq_s[3].0, aq_s[3].1),
                        ];
                        ui.fill_tex_quad(*av, quad, [(ux, uy), (ux + uw, uy), (ux, uy + uh), (ux + uw, uy + uh)], WHITE);
                    }
                    match &user {
                        Some((name, rks)) => {
                            // 名字：左黑牌（x 1992..2221 / y 33..143）正中
                            ui.text(name.as_str())
                                .pos(lay.lx(2106.), lay.ty(87.))
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .max_width(200. * lay.csx)
                                .size(lay.em(30.))
                                .color(WHITE)
                                .draw();
                            let rt = lay.rect_lt(2414., 96., 2548., 137.);
                            crate::charts_view::draw_rks_tag(ui, rt);
                            ui.text(format!("{rks:.2}"))
                                .pos(lay.lx(2434.), lay.ty(118.))
                                .anchor(0., 0.5)
                                .no_baseline()
                                .max_width(104. * lay.csx)
                                .size(lay.em(20.))
                                .color(Color::new(0., 0., 0., 1.))
                                .draw();
                        }
                        None => {
                            ui.text(crate::tr!("未登录"))
                                .pos(lay.lx(2106.), lay.ty(87.))
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .size(lay.em(30.))
                                .color(semi_white(0.8))
                                .draw();
                        }
                    }
                }

                // ===== 7) 修改栏：排行榜名次 + 5 个 song.rs 工具图标 =====
                if !self.render_clean {
                    let mb = lay.rect_lt(1639., 184., 2560., 278.);
                    crate::charts_view::draw_modbar_bg(ui, mb);
                    let st = lay.rect_lt(1687., 213., 1746., 255.);
                    ui.fill_rect(st, (*tex.icon_stats, st, ScaleType::Fit, WHITE));
                    if self.tabs.selected().view.multi_select.is_none() {
                        let cur_id = self.tabs.selected().view.selected_chart().and_then(|it| it.info.id);
                        if let Some((cid, Some(rank))) = self.ldb_rank {
                            if Some(cid) == cur_id {
                                ui.text(format!("{rank}#"))
                                    .pos(lay.lx(1782.), lay.ty(235.))
                                    .anchor(0., 0.5)
                                    .no_baseline()
                                    .size(lay.em(46.))
                                    .color(WHITE)
                                    .draw();
                            }
                        }
                        // 菜单（…）
                        let menu_r = lay.rect_lt(2135., 198., 2206., 262.);
                        self.tool_menu_rect = menu_r;
                        self.tool_menu_btn.build(ui, t, menu_r, |ui, _| {
                            let r = lay.rect_lt(2147., 213., 2194., 246.);
                            ui.fill_rect(r, (*tex.icon_bars, r, ScaleType::Fit, WHITE));
                        });
                        // 信息（ⓘ）
                        self.info_btn.build(ui, t, lay.rect_lt(2224., 196., 2292., 264.), |ui, _| {
                            let r = lay.rect_lt(2234., 207., 2282., 255.);
                            ui.fill_rect(r, (*tex.icon_info, r, ScaleType::Fit, WHITE));
                        });
                        // 编辑（✎）
                        self.edit_btn.build(ui, t, lay.rect_lt(2303., 198., 2369., 264.), |ui, _| {
                            let r = lay.rect_lt(2313., 209., 2359., 254.);
                            ui.fill_rect(r, (*tex.icon_edit, r, ScaleType::Fit, WHITE));
                        });
                        // ☆ 收藏：已收藏金色 / 未收藏白色；内置/旧式包内谱面不支持收藏 → 不画也不能点
                        let fav_state: Option<bool> = match self.tabs.selected().view.selected_chart() {
                            Some(chart)
                                if !chart.local_path.as_deref().is_some_and(|p| p.starts_with(':') || p.starts_with("builtin:")) =>
                            {
                                let bare = ChartRef::new_bare(chart.info.id, chart.local_path.as_deref());
                                Some(get_data().collections().any(|col| col.charts.iter().any(|it| it == &bare)))
                            }
                            _ => None,
                        };
                        let multi_sel = self.tabs.selected().view.multi_select.is_some();
                        let star_color = if fav_state == Some(true) {
                            Color::from_rgba(255, 193, 7, 255)
                        } else {
                            WHITE
                        };
                        if fav_state.is_some() && !multi_sel {
                            self.tool_fav_btn.build(ui, t, lay.rect_lt(2383., 196., 2453., 262.), |ui, _| {
                                let r = lay.rect_lt(2393., 206., 2443., 253.);
                                ui.fill_rect(r, (*tex.icon_star, r, ScaleType::Fit, star_color));
                            });
                        } else {
                            self.tool_fav_btn.invalidate();
                        }
                        // Mods（🔧）
                        self.tool_mod_btn.build(ui, t, lay.rect_lt(2463., 194., 2535., 266.), |ui, _| {
                            let r = lay.rect_lt(2473., 204., 2524., 256.);
                            ui.fill_rect(r, (*tex.icon_wrench, r, ScaleType::Fit, WHITE));
                        });
                    } else {
                        self.tool_menu_btn.invalidate();
                        self.info_btn.invalidate();
                        self.edit_btn.invalidate();
                        self.tool_fav_btn.invalidate();
                        self.tool_mod_btn.invalidate();
                    }
                    // 旧底栏已不在新设计里：每帧清掉残留的命中区（筛选按钮已挪到顶部「本地 / 分类」右侧）
                    self.modify_btn.invalidate();
                    self.fav_btn.invalidate();
                }

                // ===== 8) 难度条：普通态右侧接分数 / ACC / 评级；课题态右侧接 ✓ 确认格 =====
                let course_active = self.course_selection.is_some();
                {
                    let sb = lay.rect_lt(1090., 1006., 2132., 1106.);
                    crate::charts_view::draw_strip_bg(ui, sb);
                    let sw = lay.rect_lt(1090., 1006., 1596., 1106.);
                    crate::charts_view::draw_strip_white(ui, sw);

                    let sel_chart = self.tabs.selected().view.selected_chart().cloned();
                    // Phigros 栏（普通态）：难度条就是官方的选难度控件——四档难度都显示定数，
                    // 点别的槽位切当前曲目的难度：色块滑过去 + 数字滚动 + 颜色过渡（按官方录屏）；
                    // 其它栏维持原样（只有当前难度亮彩块，其余槽 "--"）。
                    let pgr_info = if chosen == ChartListType::Phigros && !course_active {
                        sel_chart.as_ref().and_then(|c| {
                            if c.chart_type != ChartType::Phigros {
                                return None;
                            }
                            let key = crate::phigros::lookup(c.info.id?)?;
                            let songs = crate::phigros::cached_songs()?;
                            let song = songs.into_iter().find(|s| s.id == key.id)?;
                            let mut nums: [Option<String>; 4] = Default::default();
                            for i in 0..4 {
                                if song.diffs[i].is_some() {
                                    let k = song.key(i);
                                    nums[i] = Some(crate::charts_view::format_chart_level(&k.level(), k.diff_val));
                                }
                            }
                            Some((key.id, nums, key.diff))
                        })
                    } else {
                        None
                    };
                    let slots: [(&str, f32); 4] = [("EZ", 1164.), ("HD", 1285.), ("IN", 1403.), ("AT", 1526.)];
                    let dark = Color::new(0.05, 0.05, 0.06, 1.);
                    if let Some((song_id, nums, cur)) = pgr_info {
                        let labels = ["EZ", "HD", "IN", "AT"];
                        // 每帧刷新四个槽位的点击热区（touch() 里用）
                        for i in 0..4 {
                            self.pgr_slot_rects[i] = lay.rect_lt(slots[i].1 - 68., 996., slots[i].1 + 66., 1114.);
                        }
                        // 底层白条：四档难度各自的定数（没有 AT 的曲目该槽显示 --）
                        for i in 0..4 {
                            let cx = slots[i].1;
                            let num = nums[i].clone().unwrap_or_else(|| "--".to_string());
                            let sz = crate::charts_view::fit_text_size(ui, &num, lay.em(40.), 104. * lay.csx);
                            ui.text(&num)
                                .pos(lay.lx(cx), lay.ty(1048.))
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .size(sz)
                                .color(dark)
                                .draw();
                            let szl = crate::charts_view::fit_text_size(ui, labels[i], lay.em(25.), 112. * lay.csx);
                            ui.text(labels[i])
                                .pos(lay.lx(cx), lay.ty(1076.))
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .size(szl)
                                .color(dark)
                                .draw();
                        }
                        // 彩色选中块：静止停在当前难度槽；切换时从旧槽滑到新槽、数字滚动、颜色过渡
                        let mut anim = self.pgr_diff_anim.clone();
                        if let Some(a) = &anim {
                            if a.song != song_id
                                || t - a.start >= PGR_DIFF_ROLL
                                || a.from >= 4
                                || a.to >= 4
                            {
                                anim = None;
                                self.pgr_diff_anim = None;
                            }
                        }
                        let diff_color = |i: usize| crate::charts_view::standard_level_color(labels[i]).unwrap_or(WHITE);
                        let (block_cx, block_color, block_label, block_num) = match anim {
                            Some(a) => {
                                let dt = (t - a.start).max(0.);
                                let ps = (dt / PGR_DIFF_SLIDE).clamp(0., 1.);
                                let es = 1. - (1. - ps).powi(3);
                                let cx = slots[a.from].1 + (slots[a.to].1 - slots[a.from].1) * es;
                                let pr = (dt / PGR_DIFF_ROLL).clamp(0., 1.);
                                let er = 1. - (1. - pr).powi(3);
                                let v = a.roll_from + (a.roll_to - a.roll_from) * er;
                                let c0 = diff_color(a.from);
                                let c1 = diff_color(a.to);
                                let col = Color::new(
                                    c0.r + (c1.r - c0.r) * es,
                                    c0.g + (c1.g - c0.g) * es,
                                    c0.b + (c1.b - c0.b) * es,
                                    1.,
                                );
                                let num = if pr >= 1. {
                                    format!("{}", a.roll_to as i64)
                                } else {
                                    format!("{}", v.floor() as i64)
                                };
                                (cx, col, labels[a.to], num)
                            }
                            None => {
                                if cur >= 4 {
                                    // 隐藏 SP 难度：官方不公布定级，占在 AT 槽位置显示 SP / ?
                                    let sp_color = Color::new(0.55, 0.22, 0.80, 1.);
                                    (slots[3].1, sp_color, "SP", "?".to_string())
                                } else {
                                    let num = nums[cur].clone().unwrap_or_else(|| "--".to_string());
                                    (slots[cur].1, diff_color(cur), labels[cur], num)
                                }
                            }
                        };
                        let rr = lay.rect_lt(block_cx - 66., 1001., block_cx + 66., 1112.);
                        crate::charts_view::draw_strip_block(ui, rr, block_color);
                        let sz = crate::charts_view::fit_text_size(ui, &block_num, lay.em(40.), 104. * lay.csx);
                        ui.text(&block_num)
                            .pos(lay.lx(block_cx), lay.ty(1048.))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(sz)
                            .color(WHITE)
                            .draw();
                        let szl = crate::charts_view::fit_text_size(ui, block_label, lay.em(25.), 112. * lay.csx);
                        ui.text(block_label)
                            .pos(lay.lx(block_cx), lay.ty(1076.))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(szl)
                            .color(WHITE)
                            .draw();
                    } else {
                    for i in 0..4 {
                        self.pgr_slot_rects[i] = Rect::new(0., 0., 0., 0.);
                    }
                    let cur_label_raw = sel_chart
                        .as_ref()
                        .map(|c| crate::charts_view::difficulty_label(&c.info.level).trim().to_string())
                        .unwrap_or_default();
                    let cur_label = cur_label_raw.to_ascii_uppercase();
                    let cur_slot = slots.iter().position(|&(l, _)| cur_label == l);
                    // 不是 EZ/HD/IN/AT 的自定义等级：没有对应的固定槽，默认顶替 AT 槽
                    // 显示谱面真实的等级名（彩虹色），其它槽照旧 "--"
                    let custom_slot = if cur_slot.is_none() && !cur_label_raw.is_empty() {
                        Some(3usize)
                    } else {
                        None
                    };
                    let show_slot = cur_slot.or(custom_slot);
                    // 难度色块（设计稿里 IN 这块红色块）：EZ 绿 #11b230 / HD 蓝 #0075b8 /
                    // IN 红 #cf1310 / AT 深灰 #383838；非标准等级默认顶替 AT 槽，用 AT 的深灰
                    if let Some(si) = show_slot {
                        // 设计稿红色块（IN 槽）实测基准框为 (1338,1001)-(1470,1112)，其它槽按该槽相对 IN 的中心差平移
                        let dx = slots[si].1 - 1403.;
                        let rr = lay.rect_lt(1338. + dx, 1001., 1470. + dx, 1112.);
                        let block_color = if custom_slot == Some(si) {
                            crate::charts_view::standard_level_color("AT").unwrap_or(WHITE)
                        } else {
                            crate::charts_view::standard_level_color(slots[si].0).unwrap_or(WHITE)
                        };
                        crate::charts_view::draw_strip_block(ui, rr, block_color);
                    }
                    for (i, &(label, cx)) in slots.iter().enumerate() {
                        let on = show_slot == Some(i);
                        let is_custom = custom_slot == Some(i);
                        // 自定义等级：这一槽的标签换成谱面自己的等级名
                        let text_label: &str = if is_custom { cur_label_raw.as_str() } else { label };
                        let num = if on {
                            sel_chart
                                .as_ref()
                                .map(|c| crate::charts_view::format_chart_level(&c.info.level, c.info.difficulty))
                                .unwrap_or_default()
                        } else {
                            "--".to_string()
                        };
                        let num_color = if on { WHITE } else { dark };
                        let lab_color = if on { WHITE } else { dark };
                        if !num.is_empty() {
                            // 等级数字自动缩字号塞进槽宽，长等级（如 15.5）不溢出
                            let sz = crate::charts_view::fit_text_size(ui, &num, lay.em(40.), 104. * lay.csx);
                            ui.text(&num)
                                .pos(lay.lx(cx), lay.ty(1048.))
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .size(sz)
                                .color(num_color)
                                .draw();
                        }
                        if is_custom {
                            // 非标准等级名：自动缩字号 + 彩虹色
                            crate::charts_view::draw_rainbow_text(
                                ui,
                                text_label,
                                lay.lx(cx),
                                lay.ty(1076.),
                                (0.5, 0.5),
                                lay.em(25.),
                                112. * lay.csx,
                                false,
                            );
                        } else {
                            let sz = crate::charts_view::fit_text_size(ui, text_label, lay.em(25.), 112. * lay.csx);
                            ui.text(text_label)
                                .pos(lay.lx(cx), lay.ty(1076.))
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .size(sz)
                                .color(lab_color)
                                .draw();
                        }
                    }
                    }
                    // 难度条下方的「异象」开关（设计样图位置：斜切灰药丸）
                    if course_active {
                        self.anomaly_btn_rect = Rect::new(0., 0., 0., 0.);
                    } else {
                        self.anomaly_btn_rect = lay.rect_lt(1067., 1134., 1238., 1197.);
                        let enabled = get_data().config.official_effects;
                        crate::charts_view::draw_anomaly_pill(ui, &lay, enabled);
                        let label_color = if enabled {
                            Color::new(0., 0., 0., 1.)
                        } else {
                            WHITE
                        };
                        ui.text("异象")
                            .pos(lay.lx(1151.), lay.ty(1167.))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(lay.em(24.))
                            .color(label_color)
                            .draw();
                    }
                    if course_active {
                        // 课题态：难度条最右端画白色 ✓ 确认格（把当前选中谱面加入课题）
                        crate::charts_view::draw_course_check(ui, &lay);
                    } else {
                    // 分数 / ACC / 评级：没有成绩时显示 0000000 / 0.00% / NEW（与参考图一致）
                    let record = self.selected_record();
                    let (score, accuracy, fc) = record.unwrap_or((0, 0.0, false));
                    ui.text(format!("{score:07}"))
                        .pos(lay.lx(1636.), lay.ty(1057.))
                        .anchor(0., 0.5)
                        .no_baseline()
                        .max_width(350. * lay.csx)
                        .size(lay.em(57.))
                        .color(WHITE)
                        .draw();
                    ui.text(format!("{:.2}%", accuracy * 100.))
                        .pos(lay.lx(1913.), lay.ty(1070.))
                        .anchor(0., 0.5)
                        .no_baseline()
                        .max_width(140. * lay.csx)
                        .size(lay.em(22.))
                        .color(WHITE)
                        .draw();
                    let ir = lay.rect_lt(2006., 976., 2129., 1097.);
                    if record.is_some() {
                        let idx = prpr::judge::icon_index(score.max(0) as u32, fc);
                        if idx == 7 {
                            ui.fill_rect(ir, (*tex.icon_phi_big, ir, ScaleType::Fit, WHITE));
                        } else {
                            ui.fill_rect(ir, (*self.rank_icons[idx], ir, ScaleType::Fit, WHITE));
                        }
                    } else {
                        // 未游玩：评级位显示半透明白色 NEW
                        let sz = crate::charts_view::fit_text_size(ui, "NEW", lay.em(46.), 108. * lay.csx);
                        ui.text("NEW")
                            .pos(ir.center().x, ir.center().y)
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(sz)
                            .color(Color::new(1., 1., 1., 150. / 255.))
                            .draw();
                    }
                    }
                }

                // ===== 9) 多选工具条（放在修改栏下方，避让新工具栏）=====
                let multi_select = self.tabs.selected().view.multi_select.is_some();
                {
                    let bw = 96. * lay.csy;
                    let mut r = Rect::new(lay.rx(2560.) - bw - 0.02, lay.ty(300.), bw, bw);
                    if let Some(selected) = self.tabs.selected_mut().view.multi_select.as_mut().filter(|_| !course_active) {
                        self.multi_operation_btn.build(ui, t, r, |ui, path| {
                            ui.fill_path(&path, semi_black(0.45));
                            let cr = r.feather(-0.01);
                            ui.fill_rect(cr, (*icons.r#mod, cr, ScaleType::Fit, WHITE));
                        });
                        if self.need_show_multi_operation_menu {
                            self.need_show_multi_operation_menu = false;
                            self.multi_operation_menu
                                .set_auto_adjust(Some(ui.screen_rect().nonuniform_feather(-0.03, -0.05)));
                            self.multi_operation_menu.set_bottom(true);
                            self.multi_operation_menu.set_selected(usize::MAX);
                            self.multi_operation_menu.set_auto_dismiss(false);
                            self.multi_operation_menu.show(ui, t, Rect::new(r.x - 0.25, r.bottom() + 0.02, 0.35, 0.4));
                        }

                        let text = tl!("multi-select-status", "count" => selected.len());
                        let tw = ui.text(&text).size(0.5).measure().w;
                        let w = tw + 0.1;
                        let sr = Rect::new(r.x - w - 0.02, r.y, w, r.h);
                        self.multi_select_btn.build(ui, t, sr, |ui, path| {
                            ui.fill_path(&path, semi_black(0.45));
                            let ir = Rect::new(sr.x + 0.04, sr.center().y, 0., 0.).feather(0.025);
                            ui.fill_rect(ir, (*icons.select, ir, ScaleType::Fit, WHITE));
                            ui.text(text)
                                .pos((ir.right() + sr.right() - 0.01) / 2., sr.center().y)
                                .size(0.5)
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .color(WHITE)
                                .draw();
                        });
                        if self.need_show_multi_select_menu {
                            self.need_show_multi_select_menu = false;
                            self.multi_select_menu
                                .set_auto_adjust(Some(ui.screen_rect().nonuniform_feather(-0.03, -0.05)));
                            self.multi_select_menu.set_bottom(true);
                            self.multi_select_menu.set_selected(usize::MAX);
                            self.multi_select_menu.show(ui, t, Rect::new(sr.x - 0.3, sr.bottom() + 0.02, 0.3, 0.2));
                        }
                        r.x = sr.x - r.w - 0.02;

                        self.multi_select_cancel_btn.build(ui, t, r, |ui, path| {
                            ui.fill_path(&path, semi_black(0.45));
                            let cr = r.feather(-0.01);
                            ui.fill_rect(cr, (*icons.close, cr, ScaleType::Fit, WHITE));
                        });
                    } else {
                        self.multi_operation_btn.invalidate();
                        self.multi_select_btn.invalidate();
                        self.multi_select_cancel_btn.invalidate();
                    }
                }
                let _ = multi_select;

                // ===== 10) 课题面板（叠加在曲绘上方，按设计稿 课题模式样图.png / 工程.psd 1:1）=====
                if course_active {
                    // 右半大板就是选中曲绘本身（ChartsView 已按原版无压缩曲绘画好），这里不再盖白板。
                    // UNDO 灰块 + 白色回车箭头 + "UNDO"
                    self.course_undo_btn.build(ui, t, lay.rect_lt(1147., 738., 1333., 898.), |ui, _| {
                        crate::charts_view::draw_course_undo(ui, &lay);
                        ui.text("UNDO")
                            .pos(lay.lx(1233.5), lay.ty(851.))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .max_width(108. * lay.csx)
                            .size(lay.em(24.))
                            .color(WHITE)
                            .draw();
                    });
                    // 黑方格本体（空槽露黑）；已选曲目的曲绘按槽位铺进黑方格，最后再叠灰色等级药丸
                    crate::charts_view::draw_course_board(ui, &lay);
                    for i in 0..3 {
                        if let Some(tex) = self.course_slot_texture(i) {
                            crate::charts_view::draw_course_slot_cover(ui, &lay, i, &tex);
                        }
                    }
                    crate::charts_view::draw_course_pills(ui, &lay);
                    // 药丸里显示已选槽位谱面的整数等级；空槽显示 "--"
                    for (i, &(cx, cy)) in crate::charts_view::COURSE_PILL_CENTERS.iter().enumerate() {
                        let level = self.course_slot_level(i);
                        let (text, color) = match &level {
                            Some(it) => (it.as_str(), WHITE),
                            None => ("--", semi_white(0.55)),
                        };
                        let sz = crate::charts_view::fit_text_size(ui, text, lay.em(34.), 66. * lay.csx);
                        ui.text(text)
                            .pos(lay.lx(cx), lay.ty(cy))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(sz)
                            .color(color)
                            .draw();
                    }
                    // ✓ 确认格（图形已在难度条里画好，这里只铺点击热区）
                    self.course_add_btn.build(ui, t, lay.rect_lt(1867., 1002., 2122., 1108.), |_, _| {});
                    // 右下播放键：直接复用谱面库原版播放键（ChartsView 已画好），这里只铺点击热区（点击开始课题）
                    self.course_play_btn.build(ui, t, lay.rect_lt(2243., 1156., 2560., 1356.), |_, _| {});
                    // 课题 HP 设置条（难度条下方、播放卡左侧）：HP 开关 / 血量上限档位 / 扣血条件
                    // 样式沿用「本地 / 分类」同款黑色斜条（draw_local_bg），白字
                    let hp_r = lay.rect_lt(1100., 1144., 1362., 1216.);
                    let val_r = lay.rect_lt(1372., 1144., 1706., 1216.);
                    let cond_r = lay.rect_lt(1716., 1144., 2090., 1216.);
                    let hp_on = self.course_hp_on;
                    self.course_hp_btn.build(ui, t, hp_r, |ui, _| {
                        crate::charts_view::draw_local_bg(ui, hp_r);
                        let txt = if hp_on { crate::tr!("HP 血量: 开") } else { crate::tr!("HP 血量: 关") };
                        let sz = crate::charts_view::fit_text_size(ui, txt, lay.em(28.), 236. * lay.csx);
                        ui.text(txt)
                            .pos(hp_r.center().x, hp_r.center().y)
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(sz)
                            .color(WHITE)
                            .draw();
                    });
                    let val_txt = {
                        let hp_val = HP_MAX_OPTIONS[self.course_hp_idx.min(HP_MAX_OPTIONS.len() - 1)];
                        let num = if hp_val.fract() == 0. { format!("{}", hp_val as i32) } else { format!("{hp_val}") };
                        format!("{} {}", crate::tr!("血量上限"), num)
                    };
                    let cond_txt = match self.course_hp_lose {
                        HpLoseCondition::BadOrMiss => crate::tr!("Bad/Miss 扣血"),
                        HpLoseCondition::NonPerfect => crate::tr!("非Perfect 扣血"),
                    };
                    if hp_on {
                        self.course_hp_val_btn.build(ui, t, val_r, |ui, _| {
                            crate::charts_view::draw_local_bg(ui, val_r);
                            let sz = crate::charts_view::fit_text_size(ui, &val_txt, lay.em(28.), 300. * lay.csx);
                            ui.text(&val_txt)
                                .pos(val_r.center().x, val_r.center().y)
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .size(sz)
                                .color(WHITE)
                                .draw();
                        });
                        self.course_hp_cond_btn.build(ui, t, cond_r, |ui, _| {
                            crate::charts_view::draw_local_bg(ui, cond_r);
                            let sz = crate::charts_view::fit_text_size(ui, cond_txt, lay.em(28.), 340. * lay.csx);
                            ui.text(cond_txt)
                                .pos(cond_r.center().x, cond_r.center().y)
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .size(sz)
                                .color(WHITE)
                                .draw();
                        });
                    } else {
                        self.course_hp_val_btn.invalidate();
                        self.course_hp_cond_btn.invalidate();
                        crate::charts_view::draw_local_bg(ui, val_r);
                        crate::charts_view::draw_local_bg(ui, cond_r);
                        let sz = crate::charts_view::fit_text_size(ui, &val_txt, lay.em(28.), 300. * lay.csx);
                        ui.text(&val_txt)
                            .pos(val_r.center().x, val_r.center().y)
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(sz)
                            .color(semi_white(0.4))
                            .draw();
                        let sz = crate::charts_view::fit_text_size(ui, cond_txt, lay.em(28.), 340. * lay.csx);
                        ui.text(cond_txt)
                            .pos(cond_r.center().x, cond_r.center().y)
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(sz)
                            .color(semi_white(0.4))
                            .draw();
                    }
                } else {
                    self.course_undo_btn.invalidate();
                    self.course_add_btn.invalidate();
                    self.course_play_btn.invalidate();
                    self.course_hp_btn.invalidate();
                    self.course_hp_val_btn.invalidate();
                    self.course_hp_cond_btn.invalidate();
                }

                // ===== 11) 分页（在线 / XC-SIM / PV服 列表；放在下方白色空白区）=====
                // Phigros 栏不分页（全部曲目一次列全），不画分页条
                if chosen != ChartListType::Local && chosen != ChartListType::Builtin && chosen != ChartListType::Phigros {
                    let total_page = self.total_page();
                    let sz = lay.em(38.);
                    let th = 0.08 * (sz - 0.04);
                    let cx = lay.lx(1600.);
                    let cy = lay.ty(1290.);
                    let pr = ui
                        .text(tl!("page", "current" => self.current_page + 1, "total" => total_page))
                        .pos(cx, cy)
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(sz)
                        .color(Color::new(0.06, 0.06, 0.08, 1.))
                        .draw();
                    let gap = 0.025;
                    let prev_page = tl!("prev-page");
                    let next_page = tl!("next-page");
                    let psz = 0.30;
                    let prev_w = ui.text(prev_page.as_ref()).no_baseline().size(psz).measure().w;
                    let next_w = ui.text(next_page.as_ref()).no_baseline().size(psz).measure().w;
                    let bh = th * 2.2;
                    let pad = 0.035;
                    let pr_rect = Rect::new(pr.x - gap - prev_w - pad * 2., cy - bh * 0.5, prev_w + pad * 2., bh);
                    self.prev_page_btn.render_text(ui, pr_rect, t, prev_page.as_ref(), psz, false);
                    let nr_rect = Rect::new(pr.right() + gap, cy - bh * 0.5, next_w + pad * 2., bh);
                    self.next_page_btn.render_text(ui, nr_rect, t, next_page.as_ref(), psz, false);
                } else {
                    self.prev_page_btn.invalidate();
                    self.next_page_btn.invalidate();
                }

                // ===== 12) 列表切换菜单 =====
                if self.need_show_tab_menu {
                    self.need_show_tab_menu = false;
                    self.tab_menu
                        .set_auto_adjust(Some(ui.screen_rect().nonuniform_feather(-0.03, -0.05)));
                    self.tab_menu.set_selected(self.tabs.selected_index());
                    self.tab_menu.set_options(self.tabs.titles());
                    self.tab_menu.set_bottom(false);
                    self.tab_menu.show(ui, t, tab_menu_anchor);
                }
            });
        });

        // ===== 弹出菜单 & 内置谱修改弹窗（原样保留）=====
        self.order_menu.render(ui, t, 1.);
        self.order_meta_menu.render(ui, t, 1.);
        if self.need_show_order_menu {
            self.need_show_order_menu = false;
            self.order_menu.set_bottom(true);
            self.order_menu.set_selected(
                self.order_menu_options
                    .iter()
                    .position(|&it| it == self.current_order)
                    .unwrap_or(usize::MAX),
            );
            self.order_menu
                .set_options(self.order_menu_options.iter().map(|it| it.label().into_owned()).collect());

            let mut r = self.order_meta_menu.rect();
            r.w = 0.3;
            r.x -= r.w + 0.02;
            r.h = 0.4;
            self.order_menu.show(ui, t, r);
        }
        self.multi_select_menu.render(ui, t, 1.);
        self.multi_operation_menu.render(ui, t, 1.);
        if self.need_show_manage_fav_menu {
            self.need_show_manage_fav_menu = false;
            self.manage_fav_menu.set_selected(usize::MAX);
            let mut r = self.multi_operation_menu.rect();
            r.w = 0.3;
            r.x -= r.w + 0.02;
            r.h = 0.4;
            self.manage_fav_menu.show(ui, t, r);
        }
        self.manage_fav_menu.render(ui, t, 1.);
        self.tab_menu.render(ui, t, 1.);
        self.tags.render(ui, t);
        self.rating.render(ui, t);

        // 内置谱修改弹窗
        if self.show_modify_dialog {
            let sr = ui.screen_rect();
            ui.fill_rect(sr, semi_black(0.6));
            let dr = Ui::dialog_rect().nonuniform_feather(0.04, 0.05);
            ui.fill_path(&dr.rounded(0.03), Color::new(0.12, 0.12, 0.14, 0.98));

            // 标题
            ui.text(tl!("library-modify-builtin"))
                .pos(dr.center().x, dr.y + 0.04)
                .anchor(0.5, 0.)
                .size(0.5)
                .draw_using(&prpr::core::BOLD_FONT);

            // 关闭按钮
            let close_r = Rect::new(dr.right() - 0.08, dr.y + 0.02, 0.06, 0.06);
            self.modify_close_btn.build(ui, t, close_r, |ui, _| {
                ui.fill_path(&close_r.rounded(0.015), semi_black(0.4));
                ui.text("✕")
                    .pos(close_r.center().x, close_r.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.4)
                    .color(WHITE)
                    .draw();
            });

            let mut y = dr.y + 0.14;
            let row_h = 0.1;

            // 宽高比
            ui.text(tl!("library-aspect-ratio"))
                .pos(dr.x + 0.06, y)
                .anchor(0., 0.)
                .size(0.4)
                .draw();
            let input_r = Rect::new(dr.right() - 0.3, y - 0.01, 0.24, 0.07);
            self.modify_aspect_btn.build(ui, t, input_r, |ui, _| {
                ui.fill_path(&input_r.rounded(0.01), semi_black(0.5));
                ui.text(&self.modify_aspect)
                    .pos(input_r.center().x, input_r.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.35)
                    .no_baseline()
                    .draw();
            });
            y += row_h;

            // 强制宽高比
            Self::render_modify_toggle(ui, dr.x + 0.06, y, tl!("library-force-aspect").as_ref(), self.modify_force_aspect, &mut self.modify_force_btn, t);
            y += row_h;

            // 新速度缓动
            Self::render_modify_toggle(ui, dr.x + 0.06, y, tl!("library-new-speed-easing").as_ref(), self.modify_new_speed, &mut self.modify_speed_btn, t);
            y += row_h;

            // UI绑定修复
            Self::render_modify_toggle(ui, dr.x + 0.06, y, tl!("library-ui-attach-fix").as_ref(), self.modify_attach_ui, &mut self.modify_attach_btn, t);
        }

        // PPSR v2 等插件的选中谱面难度面板：谱面库也按 song.rs 一样绘制（曲绘直接取当前选中谱面的曲绘）
        let artwork = self.tabs.selected().view.selected_chart().map(|it| *it.illu.texture.0);
        if let Some(artwork) = artwork {
            crate::plugins::render_plugin_difficulty_panel(
                ui,
                t,
                artwork,
                self.ppsr_collapsed,
                &mut self.ppsr_toggle,
                &mut self.ppsr_panel,
            );
        }

        Ok(())
    }

    fn render_top(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        self.tabs.selected_mut().view.render_top(ui, t);
        // 内嵌详情浮层（song.rs 的菜单 / 侧栏 / 弹窗 / 渲染设置）：画在本页所有 UI 之上
        if let Some(song) = &mut self.song_overlay {
            song.embed_render(ui, t, s.rt, self.tool_menu_rect)?;
        }
        if self.sync_fav_task.is_some() {
            ui.full_loading_simple(t);
        }
        if self.export_task.is_some() {
            let current = self.export_progress.load(Ordering::Relaxed);
            let total = self.export_total;
            ui.full_loading(tl!("multi-exporting", "current" => current, "total" => total), t);
        }
        if self.batch_download_current.is_some() || self.batch_download_queue.is_some() {
            let current = self.batch_download_progress.load(Ordering::Relaxed);
            let total = self.batch_download_total;
            let name = self.batch_download_current_name.lock().unwrap().clone();
            ui.full_loading(tl!("multi-downloading", "current" => current, "total" => total, "name" => name), t);
        }
        if self.official_video_task.is_some() {
            ui.full_loading("正在从官网下载演出动画…", t);
        }
        if self.multi_create_fav_task.is_some()
            || self.manage_fav_pre_task.is_some()
            || self.manage_fav_task.is_some()
            || self.refresh_local_fav_task.is_some()
        {
            ui.full_loading_simple(t);
        }
        Ok(())
    }

    fn next_page(&mut self) -> NextPage {
        self.next_page.take().unwrap_or_default()
    }

    fn next_scene(&mut self, s: &mut SharedState) -> NextScene {
        if let Some(scene) = self.pending_scene.take() {
            return scene;
        }
        if let Some(page) = &mut self.challenge_launcher {
            // 第一局必须是 Overlay：让谱面库留在场景栈底，结算 Pop 才能回来。
            return match page.next_scene(s) {
                NextScene::Replace(scene) => NextScene::Overlay(scene),
                other => other,
            };
        }
        self.tabs.selected_mut().view.next_scene().unwrap_or_default()
    }
}