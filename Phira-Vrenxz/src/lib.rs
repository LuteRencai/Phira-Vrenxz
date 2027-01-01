prpr_l10n::tl_file!("common" ttl crate::);

#[rustfmt::skip]
#[cfg(closed)]
mod inner;

mod anim;
/// 反作弊：注入 / 代码段 / 调试器检测
mod anticheat;
mod achievement;
mod bgshot;
/// 机器码上报与封禁
pub mod ban;
mod tips;
mod censor;
mod charts_view;
pub mod character;
mod client;

/// 调试用：见 `client::net_probe`。
pub fn net_probe() -> bool {
    client::net_probe()
}
mod data;
pub(crate) mod data_transfer;
mod extra_l10n;
mod extension;
mod hot_update;
mod icons;
mod images;
mod ios_shared;
mod lanzou;
mod lan;
mod login;
mod migrate;
mod mp;
mod pack;
mod page;
mod plugin;
mod plugins;
mod ppsr_features;
/// Phigros 查分（BEST 30）数据链路，移植自 phi-plugin
pub mod phiscore;
/// Phira 查分（官方 API，Best 池）
pub mod phirascore;
/// 本地成绩服务器的 RKS 排行榜
pub mod board;
/// 成绩图导出后的平台落地（安卓存相册 / iOS 系统分享）
pub mod share;
/// BEST 30 成绩图导出
pub mod b30image;
mod popup;
mod rate;
mod recorder;
mod render;
mod resource;
mod score_upload;
mod scene;
mod splash_ui;
mod steam;
#[cfg(target_os = "windows")]
pub mod native_edit;
mod crash_extra;
mod tabs;
mod tags;
mod threed;
mod uml;
mod webview;
mod xcsim;
pub mod phigros;
mod xcsim_theme;

use anyhow::Context;
use anyhow::Result;
use data::Data;
use macroquad::prelude::*;
use prpr::{
    build_conf,
    core::{init_assets, MAIN_FONT, PGR_FONT},
    ext::SafeTexture,
    log,
    scene::{show_error, show_message, CrashCode},
    time::TimeManager,
    ui::{cleanup_audio, FontArc, TextPainter},
    Main,
};
use prpr_l10n::set_prefered_locale;
#[cfg(not(feature = "hykb"))]
use prpr_l10n::{LanguageIdentifier, GLOBAL, LANGS, LANG_IDENTS};
use scene::{SetupScene, StudioLogoScene};
use std::{
    any::Any,
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc, Mutex,
    },
};
use tracing::{error, info, warn};

#[cfg(target_os = "android")]
use jni::{
    objects::{JClass, JString},
    sys::jint,
    EnvUnowned,
};

#[cfg(target_os = "windows")]
pub static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static MESSAGES_TX: Mutex<Option<mpsc::Sender<bool>>> = Mutex::new(None);
static DATA_PATH: Mutex<Option<String>> = Mutex::new(None);
static CACHE_DIR: Mutex<Option<String>> = Mutex::new(None);
pub static mut DATA: Option<Data> = None;

/// UI 显示版本（协议版本仍用 CARGO_PKG_VERSION）
pub const APP_VERSION: &str = "1.3.33Pro";
static CRASH_SCENE_SHOWN: AtomicBool = AtomicBool::new(false);

/// 拖拽导入谱面完成后置位，主场景 update 消费后刷新内存谱面列表（与手动导入一致）。
pub static DROPPED_IMPORT_DIRTY: AtomicBool = AtomicBool::new(false);

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        format!("{payload:?}")
    }
}

#[cfg(target_env = "ohos")]
use napi_derive_ohos::napi;

#[cfg(closed)]
pub async fn load_res(name: &str) -> Vec<u8> {
    let bytes = load_file(name).await.unwrap();
    inner::resolve_data(bytes)
}

#[allow(unused)]
pub async fn load_res_tex(name: &str) -> SafeTexture {
    #[cfg(closed)]
    {
        let bytes = load_res(name).await;
        let image = image::load_from_memory(&bytes).unwrap();
        image.into()
    }
    #[cfg(not(closed))]
    prpr::ext::BLACK_TEXTURE.clone()
}

pub fn sync_data() {
    if get_data().language.is_none() {
        #[cfg(feature = "hykb")]
        let default_lang = "zh-CN".to_owned();
        #[cfg(not(feature = "hykb"))]
        let default_lang = LANGS[GLOBAL.order.lock().unwrap()[0]].to_owned();
        get_data_mut().language = Some(default_lang);
    }
    // Languages removed from the build: migrate old configs to the first supported language.
    let unsupported = get_data()
        .language
        .as_ref()
        .and_then(|it| it.parse::<LanguageIdentifier>().ok())
        .map_or(true, |id| !GLOBAL.lang_map.contains_key(&id));
    if unsupported {
        get_data_mut().language = Some(LANG_IDENTS[0].to_string());
    }
    set_prefered_locale(get_data().language.as_ref().and_then(|it| it.parse().ok()));
    // 课题牌子跟着账号走：登录 PV 服时，本地配置里的牌子必须就是这个号的那块。
    // 旧存档里可能留着别的号（或测试）拿到的牌子，不清掉的话结算页会显示它。
    if get_data().local_account {
        if let Some(me) = get_data().me.as_ref() {
            let (color, rank) = (me.challenge_color, me.challenge_rank);
            if get_data().config.challenge_rank != rank || get_data().config.challenge_color != color {
                let config = &mut get_data_mut().config;
                config.challenge_color = color;
                config.challenge_rank = rank;
            }
        }
    }
    let _ = client::set_access_token_sync(get_data().tokens.as_ref().map(|it| &*it.0));
}

pub fn set_data(data: Data) {
    unsafe {
        DATA = Some(data);
    }
}

#[allow(static_mut_refs)]
pub fn get_data() -> &'static Data {
    unsafe { DATA.as_ref().unwrap() }
}

#[allow(static_mut_refs)]
pub fn get_data_mut() -> &'static mut Data {
    unsafe { DATA.as_mut().unwrap() }
}

#[cfg(target_os = "android")]
pub(crate) fn writable_data_dir() -> Option<String> {
    DATA_PATH.lock().unwrap().clone()
}

pub fn save_data() -> Result<()> {

    // 只有「正在复制旧数据」时才跳过存盘，避免迁移过程中覆盖半成品；
    // 迁移完成后必须正常保存，否则导入的谱面/成绩/设置在重启后会全部消失。
    if migrate::copying() {
        return Ok(());
    }
    let root = match dir::root().with_context(|| "save_data: resolve root dir") {
        Ok(root) => root,
        Err(err) => {
            error!(?err, "save_data: cannot resolve data root, skip saving");
            return Ok(());
        }
    };
    let path = format!("{root}/data.json");
    let body = match serde_json::to_string(get_data()) {
        Ok(body) => body,
        Err(err) => {
            error!(?err, "save_data: cannot serialize data, skip saving");
            return Ok(());
        }
    };
    match std::fs::write(&path, body.as_bytes()).with_context(|| format!("save_data: write {path}")) {
        Ok(()) => {}
        Err(err) => {
            // 有的机器上目标文件的 ACL 会比目录更严（写不进去但目录可写），
            // 先删后建通常能绕过，成功了就继续，失败也不让游戏退出。
            if std::fs::remove_file(&path).is_ok()
                && std::fs::write(&path, body.as_bytes()).is_ok()
            {
                warn!(?err, "save_data: rewritten after removing stale file");
            } else {
                error!(?err, "save_data failed, keep running without persisting");
            }
        }
    }
    Ok(())
}

/// 轮询引擎层接收到的拖拽文件路径（桌面端支持）。
/// 每帧调用，返回本轮新拖入的文件路径列表。
#[cfg(target_os = "windows")]
fn poll_dropped_files() -> Vec<String> {
    let mut paths = Vec::new();
    let quad_ctx = unsafe { get_internal_gl() }.quad_context;
    let count = quad_ctx.dropped_file_count();
    for i in 0..count {
        if let Some(path) = quad_ctx.dropped_file_path(i) {
            if let Some(s) = path.to_str() {
                paths.push(s.to_owned());
            }
        }
    }
    quad_ctx.clear_dropped_files();
    // 调试辅助：--drop-test=<zip> 在首帧模拟一次拖拽，走完整导入+刷新链路
    #[cfg(debug_assertions)]
    {
        use std::sync::atomic::AtomicBool;
        static DROP_TEST_TAKEN: AtomicBool = AtomicBool::new(false);
        if !DROP_TEST_TAKEN.swap(true, Ordering::Relaxed) {
            for arg in std::env::args().skip(1) {
                if let Some(p) = arg.strip_prefix("--drop-test=") {
                    paths.push(p.to_owned());
                }
            }
        }
    }
    if !paths.is_empty() {
        eprintln!("[drop-debug] poll got: {paths:?}");
    }
    paths
}

/// 导入拖入的谱面压缩包（zip）到自定义谱面目录，并刷新内存列表。
async fn import_dropped_chart(path: String) {
    let err_ctx = || format!("导入谱面失败: {path}");
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(err) => {
            show_error(anyhow::Error::new(err).context(err_ctx()));
            return;
        }
    };
    match scene::import_chart_any(file).await {
        Ok((charts, warnings)) => {
            for chart in &charts {
                eprintln!("[drop-debug] import ok: {}", chart.info.name);
            }
            {
                let data = get_data_mut();
                data.charts.extend(charts);
            }
            let _ = save_data();
            DROPPED_IMPORT_DIRTY.store(true, Ordering::Relaxed);
            if let Some(w) = scene::parse_warnings_to_string(&warnings) {
                show_message(format!("已导入谱面\n{w}")).warn();
            } else {
                show_message("已导入谱面").warn();
            }
        }
        Err(err) => show_error(err.context(err_ctx())),
    }
}

#[cfg(target_os = "windows")]
extern "C" {
    fn FindWindowW(lpClassName: *const u16, lpWindowName: *const u16) -> *mut std::ffi::c_void;
    fn ShowWindow(hWnd: *mut std::ffi::c_void, nCmdShow: i32) -> i32;
}

pub fn set_fullscreen_mode(fullscreen: bool) {
    // Windows 上不走独占全屏，改成无边框窗口铺满屏幕：独占全屏会把窗口里的
    // WebView 子窗口（小游戏网页）盖住，无边框窗口就是普通窗口，叠得住。
    #[cfg(target_os = "windows")]
    let handled = crate::webview::set_borderless_fullscreen(fullscreen);
    #[cfg(not(target_os = "windows"))]
    let handled = false;
    if !handled {
        macroquad::window::set_fullscreen(fullscreen);
    }
    #[cfg(target_os = "windows")]
    unsafe {
        let class: Vec<u16> = "Shell_TrayWnd\0".encode_utf16().collect();
        let hwnd = FindWindowW(class.as_ptr(), std::ptr::null());
        if !hwnd.is_null() {
            ShowWindow(hwnd, if fullscreen { 0 } else { 5 });
        }
    }
}

pub(crate) mod dir {
    use anyhow::Result;

    use crate::{CACHE_DIR, DATA_PATH};

    fn ensure(s: &str) -> Result<String> {
        // 绝对路径（如 cache_image_local 传入的 DATA_PATH/cache/image）直接使用，
        // 避免再次拼接 DATA_PATH 变成 F:\xxx/F:\xxx/... 触发 os error 123
        let s = if std::path::Path::new(s).is_absolute() {
            s.to_owned()
        } else {
            let data_path = DATA_PATH.lock().unwrap();
            let prefix = data_path.as_ref().map(|it| it.as_str()).unwrap_or(".");
            format!("{prefix}/{s}")
        };
        let path = std::path::Path::new(&s);
        if !path.exists() {
            std::fs::create_dir_all(path)?;
        }
        Ok(s)
    }

    pub fn cache() -> Result<String> {
        if let Some(cache) = &*CACHE_DIR.lock().unwrap() {
            ensure(cache)
        } else {
            ensure("cache")
        }
    }

    pub fn bold_font_path() -> Result<String> {
        Ok(format!("{}/bold.ttf", root()?))
    }

    pub fn cache_image_local() -> Result<String> {
        ensure(&format!("{}/image", cache()?))
    }

    pub fn root() -> Result<String> {
        ensure("data")
    }

    pub fn charts() -> Result<String> {
        ensure("data/charts")
    }

    pub fn collections() -> Result<String> {
        ensure("data/collections")
    }

    pub fn custom_charts() -> Result<String> {
        ensure("data/charts/custom")
    }

    pub fn downloaded_charts() -> Result<String> {
        ensure("data/charts/download")
    }

    pub fn respacks() -> Result<String> {
        ensure("data/respack")
    }

    pub fn fonts() -> Result<String> {
        ensure("data/fonts")
    }
}

async fn the_main() -> Result<()> {
    log::register();
    bgshot::init();

    std::panic::set_hook(Box::new(|info| {
        let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            format!("{:?}", info.payload())
        };
        let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        crash_extra::record_panic(&message, location.clone());
        let bt = std::backtrace::Backtrace::force_capture();
        error!(
            "panic occurred: {} at {}\n{}",
            message,
            location.clone().unwrap_or_else(|| "unknown".to_string()),
            bt
        );
        // 桌面端 exe 没有控制台，日志看不到；把 panic 现场单独落盘，方便排查 6010 这类崩溃。
        let _ = std::panic::catch_unwind(|| {
            if let Ok(root) = dir::root() {
                let path = std::path::Path::new(&root).join("crash_panic.log");
                let text = format!(
                    "panic: {message}\nat: {}\n{bt}\n\n",
                    location.unwrap_or_else(|| "unknown".to_string()),
                    bt = std::backtrace::Backtrace::force_capture()
                );
                use std::io::Write as _;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                    let _ = f.write_all(text.as_bytes());
                }
            }
        });
    }));

    #[cfg(target_env = "ohos")]
    {
        *DATA_PATH.lock().unwrap() = Some("/data/storage/el2/base".to_owned());
        *CACHE_DIR.lock().unwrap() = Some("/data/storage/el2/base/cache".to_owned());
        prpr::core::DPI_VALUE.store(250, std::sync::atomic::Ordering::Relaxed);
    };

    init_assets();
    // 初始化成就系统（进度保存在 <数据目录>/achievements.json）
    match dir::root() {
        Ok(data_dir) => {
            if let Err(e) = achievement::init_manager(std::path::Path::new(&data_dir)) {
                tracing::warn!(?e, "初始化成就系统失败");
            }
        }
        Err(e) => tracing::warn!(?e, "获取数据目录失败，成就系统未初始化"),
    }
    // 老玩家的成就进度在 data/achievements.json 里，启动时直接判一次并把已解锁的同步给 Steam
    achievement::reconcile_steam();
    #[cfg(target_os = "android")]
    {
        // 兜底：Android 首次启动若 assets 复制不完整，直接写入内置背景，避免初始化失败。
        // assets 位于 DATA_PATH/assets（与 scene::assets_root 一致），不在 DATA_PATH/data 下。
        let bg = crate::scene::assets_root().join("backgrounds/background.jpg");
        if !bg.exists() {
            if let Some(parent) = bg.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&bg, include_bytes!("../../assets/backgrounds/background.jpg"));
        }
    }

    #[cfg(target_os = "windows")]
    {
        // 双击 exe 直接启动时 cwd 可能不在项目根（如 target\\release），
        // 从 cwd / exe 目录向上多级探测真正的 data 目录，避免读到空的 data.json 与谱面。
        if DATA_PATH.lock().unwrap().is_none() {
            let mut bases: Vec<std::path::PathBuf> = Vec::new();
            if let Ok(cwd) = std::env::current_dir() {
                bases.push(cwd);
            }
            if let Some(exe_dir) = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            {
                bases.push(exe_dir);
            }
            let mut seen = std::collections::HashSet::new();
            'outer: for base in bases {
                let mut cur = base;
                for _ in 0..=5 {
                    let data_dir = cur.join("data");
                    let has_charts_dir = data_dir.join("charts").is_dir()
                        && std::fs::read_dir(data_dir.join("charts"))
                            .map(|mut it| it.next().is_some())
                            .unwrap_or(false);
                    let has_charts_in_json = std::fs::read_to_string(data_dir.join("data.json"))
                        .ok()
                        .and_then(|s| {
                            serde_json::from_str::<serde_json::Value>(&s)
                                .ok()
                                .and_then(|v| v.get("charts").and_then(|c| c.as_array()).map(|a| a.len()))
                        })
                        .map(|n| n > 0)
                        .unwrap_or(false);
                    let is_real = has_charts_dir || has_charts_in_json;
                    if !seen.contains(&data_dir) && is_real {
                        let root_s = cur.to_string_lossy().into_owned();
                        *DATA_PATH.lock().unwrap() = Some(root_s.clone());
                        // 顺带切换 cwd 到数据根，修复 assets/cache 等其它相对路径依赖
                        if let Err(err) = std::env::set_current_dir(&cur) {
                            error!("failed to set current dir to {root_s}: {err:?}");
                        }
                        if let Ok(cwd) = std::env::current_dir() {
                            prpr::scene::set_loading_art_root(cwd.join("data/charts"));
                        }
                        break 'outer;
                    }
                    seen.insert(data_dir);
                    if !cur.pop() {
                        break;
                    }
                }
            }
        }
    }

    #[cfg(target_os = "android")]
    {
        if let Some(dir) = DATA_PATH.lock().unwrap().clone() {
            if let Err(err) = std::env::set_current_dir(&dir) {
                error!("failed to set current dir to {dir}: {err:?}");
            }
        }
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let _guard = rt.enter();

    #[cfg(target_os = "ios")]
    {
        use objc2_foundation::{NSSearchPathDirectory, NSSearchPathDomainMask, NSSearchPathForDirectoriesInDomains};

        let directories = NSSearchPathForDirectoriesInDomains(NSSearchPathDirectory::LibraryDirectory, NSSearchPathDomainMask::UserDomainMask, true);
        let path = directories.firstObject().unwrap().to_string();
        *DATA_PATH.lock().unwrap() = Some(path);
        *CACHE_DIR.lock().unwrap() = Some("Caches".to_owned());
    }
    // iOS「文件」App 共享目录：Documents/谱面、Documents/资源包
    ios_shared::ensure_shared_dirs();

    let dir = dir::root()?;
    prpr::hud::set_root(dir.clone());
    let mut data: Data = std::fs::read_to_string(format!("{dir}/data.json"))
        .map_err(anyhow::Error::new)
        .and_then(|s| Ok(serde_json::from_str(&s)?))
        .unwrap_or_default();
    data.init().await?;
    set_data(data);
    plugins::init();
    prpr::scene::GLOBAL_OVERLAY.with(|f| *f.borrow_mut() = Some(crate::plugins::render_global));
    prpr::scene::GLOBAL_FRAME.with(|f| *f.borrow_mut() = Some(crate::mp::live_rank::frame));
    sync_data();
    save_data()?;

    // 机器码上报 + 封禁检查（后台线程，开屏页等待它给出结果）
    ban::start();
    // 反作弊检测（注入 / 代码段完整性 / 调试器），命中即本地锁死并上报
    anticheat::start();


    tokio::spawn(censor::preload());

    let rx = {
        let (tx, rx) = mpsc::channel();
        *MESSAGES_TX.lock().unwrap() = Some(tx);
        rx
    };

    unsafe { get_internal_gl() }
        .quad_context
        .display_mut()
        .set_pause_resume_listener(on_pause_resume);

    #[cfg(target_os = "windows")]
    if let Some(hwnd) = unsafe { get_internal_gl() }
        .quad_context
        .display()
        .native_window_handle()
    {
        crate::MAIN_HWND.store(hwnd, Ordering::Relaxed);
        info!("cached main hwnd: {hwnd:#x}");
        // 通用输入对话框（设置项、收藏夹、房间号等）也接系统输入点：
        // 文字/选区/光标由游戏画，键盘交给系统 EDIT（输入法、Ctrl+A/C/V 全可用）
        prpr::scene::set_dialog_input(Some(prpr::scene::DialogInputHooks {
            input: crate::native_edit::dialog_input,
            select_all: crate::native_edit::dialog_select_all,
            release: crate::native_edit::dialog_release,
            place: crate::native_edit::dialog_place,
        }));
    } else {
        info!("failed to obtain main hwnd via native_window_handle");
    }

    let pgr_font = FontArc::try_from_vec(load_file("fonts/phigros.ttf").await?)?;
    PGR_FONT.with(move |it| *it.borrow_mut() = Some(TextPainter::new(pgr_font, None)));

    // 韩文回退：优先 assets/fonts/korean.ttf，Windows 上退回系统 Malgun Gothic
    let korean_font: Option<FontArc> = {
        let mut candidate = None;
        if let Ok(bytes) = load_file("fonts/korean.ttf").await {
            candidate = FontArc::try_from_vec(bytes).ok();
        }
        #[cfg(windows)]
        if candidate.is_none() {
            candidate = std::fs::read("C:/Windows/Fonts/malgun.ttf")
                .ok()
                .and_then(|bytes| FontArc::try_from_vec(bytes).ok());
        }
        candidate
    };
    if let Some(font) = korean_font.clone() {
        prpr::core::KOREAN_FALLBACK.with(move |it| *it.borrow_mut() = Some(font));
    }

    // 主字体：优先使用玩家导入的自定义字体，否则回退到内置字体
    let builtin_font = FontArc::try_from_vec(load_file("fonts/font.ttf").await?)?;
    let (main_font, fallback) = {
        let data = get_data();
        let custom = data
            .font_id
            .checked_sub(1)
            .and_then(|i| data.fonts.get(i))
            .and_then(|f| dir::fonts().ok().map(|root| format!("{root}/{}", f.file)))
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| FontArc::try_from_vec(bytes).ok());
        match custom {
            Some(font) => (font, Some(builtin_font.clone())),
            None => (builtin_font.clone(), None),
        }
    };
    MAIN_FONT.with(move |it| *it.borrow_mut() = Some(prpr::core::make_text_painter(main_font, fallback)));

    // 被封禁踢回开屏时复用同一份字体
    let kick_font = builtin_font.clone();

    let first_scene: Box<dyn prpr::scene::Scene> = {

        // 与 Phigros 一致：开屏（StudioLogoScene）为唯一启动场景，LoginScene 已删除并合并入开屏，
        // 主界面在开屏播放期间后台加载完成，结束后直接进入；仅首次设置保留前置 SetupScene。
        let inner: Option<Box<dyn prpr::scene::Scene>> =
            if !get_data().initial_setup_done || std::env::var_os("PHIRA_FORCE_SETUP").is_some() {
                Some(Box::new(SetupScene::new(builtin_font.clone())))
            } else {
                None
            };

        let studio = StudioLogoScene::new(inner, builtin_font).await;
        #[cfg(not(target_os = "android"))]
        {
            Box::new(studio)
        }
        #[cfg(target_os = "android")]
        {
            Box::new(studio)
        }
    };
    let mut main = Main::new(first_scene, TimeManager::default(), None).await?;

    let tm = TimeManager::default();
    let mut fps_time = -1;

    const FPS_BUF_SIZE: usize = 60;
    let mut fps_times = VecDeque::<f32>::with_capacity(FPS_BUF_SIZE);
    let mut last_frame_start = f32::NAN;
    let mut fps_time_sum = 0.;

    let mut paused = false;

    // 启动一律窗口化，不自动进全屏（要全屏自己按 F11 或去设置里开）。
    // 同时把配置里的残留状态清掉，避免下次启动又试图全屏、界面状态对不上。
    #[cfg(target_os = "windows")]
    if get_data().config.fullscreen_mode {
        let data = get_data_mut();
        data.config.fullscreen_mode = false;
        drop(data);
        let _ = save_data();
    }

    #[cfg(target_os = "windows")]
    if get_data().config.console_enabled {
        crate::set_console_enabled(true);
    }

    // Windows 默认定时器精度是 15.6ms：thread::sleep 请求任何小于一拍的时长都会被
    // 凑成一整拍（本机实测请求 8ms → 实际 15.5ms、请求 4ms → 也是 15.5ms），锁帧时
    // 帧间隔就在 15.6 / 31.2ms 之间跳，看上去就是「时不时卡一下、掉帧」。
    // 把精度提到 1ms，再配合下面按剩余时间分片补足，帧间隔才稳定。
    #[cfg(target_os = "windows")]
    {
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn timeBeginPeriod(period: u32) -> u32;
            fn timeEndPeriod(period: u32) -> u32;
        }
        unsafe {
            timeBeginPeriod(1);
        }
    }

    // 帧间隔剖析（PVR_PERF_LOG=1）：把每帧拆成 update / render / 锁帧等待 / 等帧
    // 四段，1 秒打一次汇总，超过 33ms 的单帧立刻打出来。用来定位「大厅也卡」到底
    // 卡在算力还是卡在等待。
    let pf_on = std::env::var_os("PVR_PERF_LOG").is_some_and(|v| v != "0");
    let pf_upd = std::cell::Cell::new(0f64);
    let pf_rnd = std::cell::Cell::new(0f64);
    let mut pf_prev: Option<(f64, f64, f64, f64, f64)> = None;
    let mut pf_buf: VecDeque<f32> = VecDeque::with_capacity(512);
    let mut pf_sum = (0f32, 0f32, 0f32, 0f32); // total, update, render, wait
    let mut pf_count = 0u32;
    let mut pf_last = tm.real_time();
    // 诊断用：PVR_FPS_LIMIT=60 临时改写帧率上限（不改配置、不进存档）
    let pf_fps_override = std::env::var_os("PVR_FPS_LIMIT")
        .and_then(|v| v.to_str().and_then(|s| s.trim().parse::<f32>().ok()))
        .filter(|v| *v >= 0.);

    'app: loop {
        let frame_start = tm.real_time();

        // 上一帧的收尾统计（要等这一帧开始才能算出「等帧」耗时）
        if pf_on {
            if let Some((f0, t_upd, t_rnd, t_slp, t_sleep_end)) = pf_prev.take() {
                let total = ((frame_start - f0) * 1000.) as f32;
                let upd = ((t_upd - f0) * 1000.) as f32;
                let rnd = ((t_rnd - t_upd) * 1000.) as f32;
                let slp = ((t_sleep_end - t_slp) * 1000.) as f32;
                let wait = ((frame_start - t_sleep_end) * 1000.) as f32;
                if pf_buf.len() == 512 {
                    pf_buf.pop_front();
                }
                pf_buf.push_back(total);
                pf_sum.0 += total;
                pf_sum.1 += upd;
                pf_sum.2 += rnd;
                pf_sum.3 += wait;
                pf_count += 1;
                if total > 33. {
                    eprintln!(
                        "[PVR_STALL] frame={total:.1}ms upd={upd:.1} rnd={rnd:.1} sleep={slp:.1} wait={wait:.1}"
                    );
                }
                if frame_start - pf_last >= 1.0 {
                    let mut sorted: Vec<f32> = pf_buf.iter().copied().collect();
                    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let n = pf_count.max(1) as f32;
                    let pct = |q: f32| -> f32 {
                        if sorted.is_empty() {
                            0.
                        } else {
                            sorted[((sorted.len() - 1) as f32 * q) as usize]
                        }
                    };
                    eprintln!(
                        "[PVR_FRAME] n={pf_count} p50={:.1} p95={:.1} max={:.1} | upd={:.1} rnd={:.1} wait={:.1} ms",
                        pct(0.5),
                        pct(0.95),
                        pct(1.0),
                        pf_sum.1 / n,
                        pf_sum.2 / n,
                        pf_sum.3 / n,
                    );
                    pf_last = frame_start;
                    pf_sum = (0., 0., 0., 0.);
                    pf_count = 0;
                }
            }
        }
        if !last_frame_start.is_nan() {
            if fps_times.len() == FPS_BUF_SIZE {
                fps_time_sum -= fps_times.pop_front().unwrap();
            }
            let frame_time = frame_start as f32 - last_frame_start;
            fps_times.push_back(frame_time);
            fps_time_sum += frame_time;
        }
        last_frame_start = frame_start as f32;
        // Catch panics on the main thread so they enter the crash screen
        // instead of unwinding through the C boundary and aborting the app.
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            let signal = if paused {
                rx.recv_timeout(std::time::Duration::from_secs(1)).ok()
            } else {
                rx.try_recv().ok()
            };
            if let Some(msg) = signal {
                paused = msg;
                if msg {
                    main.pause()?;
                } else {
                    main.resume()?;
                }
            }
            if !paused {
                // iOS 共享文件夹（Documents/谱面、Documents/资源包）自动导入；非 iOS 为空操作
                ios_shared::poll();
                #[cfg(target_os = "windows")]
                {
                    // 拖拽导入谱面：把拖入窗口的 zip 导入自定义谱面
                    let dropped = poll_dropped_files();
                    if !dropped.is_empty() {
                        for path in dropped {
                            tokio::spawn(import_dropped_chart(path));
                        }
                    }
                    // 窗口不在前台（Alt+Tab / 最小化 / 被系统通知盖住）→ 谱面自动暂停
                    let hwnd = crate::MAIN_HWND.load(Ordering::Relaxed);
                    if hwnd != 0 {
                        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic};
                        let fg = unsafe { GetForegroundWindow() } as isize;
                        let minimized = unsafe { IsIconic(hwnd as _) } != 0;
                        if minimized || fg != hwnd {
                            prpr::scene::request_auto_pause();
                        }
                    }
                }
                if is_key_pressed(KeyCode::F11) {
                    let data = get_data_mut();
                    data.config.fullscreen_mode = !data.config.fullscreen_mode;
                    set_fullscreen_mode(data.config.fullscreen_mode);
                    let _ = save_data();
                }
                if is_key_pressed(KeyCode::F10) {
                    recorder::recorder().lock().unwrap().toggle();
                }
                if recorder::take_render_on_next_play() {
                    recorder::recorder().lock().unwrap().start();
                }
                main.update()?;
                {
                    let data = get_data();
                    let avg = if fps_times.is_empty() {
                        0.
                    } else {
                        1. / (fps_time_sum / fps_times.len() as f32)
                    };
                    prpr::scene::set_fps_overlay(
                        data.config.show_fps,
                        data.config.fps_position,
                        avg,
                    );
                }
                if pf_on {
                    pf_upd.set(tm.real_time());
                }
                let render_res = MAIN_FONT.with(|it| {
                    let mut guard = it.borrow_mut();
                    match guard.as_mut() {
                        Some(painter) => main.render(painter),
                        None => Ok(()),
                    }
                });
                render_res?;
                if pf_on {
                    pf_rnd.set(tm.real_time());
                }
                recorder::recorder().lock().unwrap().capture_frame();
            }
            prpr::ext::flush_pending_texture_deletions();
            Ok(())
        }));
        let res = match res {
            Ok(res) => res,
            Err(payload) => {
                let message = panic_message(&*payload);
                error!("caught panic on main thread: {message}");
                if !CRASH_SCENE_SHOWN.swap(true, Ordering::SeqCst) {
                    let crash_code = crash_extra::make_crash_code(&message);
                    let entered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        main.enter_crash_scene(crash_code, ttl!("crash-unexpected").into_owned())
                    }));
                    match entered {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => error!("failed to enter crash scene: {err:?}"),
                        Err(payload) => error!("crash scene itself panicked: {}", panic_message(&*payload)),
                    }
                }
                Ok(())
            }
        };
        if let Err(err) = res {
            error!("uncaught error: {err:?}");
            show_error(err);
        }
        // 游玩 / 主页中被服务器封禁：强制退回开屏页（开屏页会显示封禁原因）
        if !ban::in_splash() && ban::is_banned() {
            info!("device banned while in game, back to splash");
            let studio = crate::scene::StudioLogoScene::new(None, kick_font.clone()).await;
            if let Err(err) = main.reset_to_scene(Box::new(studio)) {
                error!("failed to reset scene after ban: {err:?}");
            }
            ban::set_in_splash(true);
        }

        if main.should_exit() {
            prpr::gamepad::shutdown();
            break 'app;
        }

        let t = tm.real_time();

        let fps_now = t as i32;
        if fps_now != fps_time {
            fps_time = fps_now;
            if fps_times.len() == FPS_BUF_SIZE {
                // 每秒一行，平时会一直刷控制台；要看得设 PVR_PERF_LOG=1
                static FPS_LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                if *FPS_LOG.get_or_init(|| {
                    std::env::var_os("PVR_PERF_LOG").is_some_and(|v| v != "0")
                }) {
                    let actual_fps = 1. / (fps_time_sum / FPS_BUF_SIZE as f32);
                    let current_fps = 1. / (t - frame_start);
                    info!("FPS {} (capped at {})", current_fps as u32, actual_fps as u32);
                }
            }
        }

        // While the offline renderer runs in a child process it competes for
        // GPU/CPU; cap the UI to 30 fps so the window stays responsive instead
        // of fighting the renderer for every frame.
        let limit = if let Some(v) = pf_fps_override {
            v
        } else if crate::render::is_rendering() {
            30.0
        } else if crate::webview::is_open() {
            // 网页开着时游戏画面被完全盖住，没必要还满速刷帧抢 GPU
            30.0
        } else {
            get_data().config.fps_limit as f32
        };
        // 模态弹窗是一整块半透明遮罩。关掉垂直同步时界面能跑到 1000+ fps，
        // 呈现和桌面合成器抢跑，合成出来的画面偶尔会把「页面」和「页面+遮罩」
        // 叠进同一帧 —— 看着就是弹窗后面的页面整片忽明忽暗。弹窗期间临时把帧率
        // 压到 60 并打开垂直同步，关掉弹窗再按用户的设置恢复。
        let dialog_open = prpr::scene::dialog_open();
        {
            use std::sync::atomic::{AtomicU8, Ordering};
            static FORCED_VSYNC: AtomicU8 = AtomicU8::new(0);
            if dialog_open {
                if FORCED_VSYNC.swap(1, Ordering::Relaxed) != 1 {
                    prpr::set_swap_interval(1);
                }
            } else if FORCED_VSYNC.swap(0, Ordering::Relaxed) == 1 {
                let c = &get_data().config;
                prpr::set_swap_interval(if c.vsync && !c.eff_vsync_off() { 1 } else { 0 });
            }
        }
        let limit = if dialog_open {
            if limit <= 0.0 {
                60.0
            } else {
                limit.min(60.0)
            }
        } else {
            limit
        };
        let t_sleep_start = tm.real_time();
        if limit > 0.0 {
            let target = 1. / limit as f64;
            // 分片补足：先按「剩余时间 - 余量」睡，最后一小段自旋。系统定时器精度
            // 是 1ms（Windows 上已由 timeBeginPeriod 提到 1ms），留 1.2ms 余量就
            // 不会睡过头，帧间隔也就不会在整拍上跳。
            #[cfg(target_os = "windows")]
            const MARGIN: f64 = 0.0012;
            #[cfg(not(target_os = "windows"))]
            const MARGIN: f64 = 0.0004;
            loop {
                let remain = target - (tm.real_time() - frame_start);
                if remain <= 0.0 {
                    break;
                }
                if remain > MARGIN {
                    std::thread::sleep(std::time::Duration::from_secs_f64(remain - MARGIN));
                } else {
                    std::hint::spin_loop();
                }
            }
        }
        if pf_on {
            pf_prev = Some((frame_start, pf_upd.get(), pf_rnd.get(), t_sleep_start, tm.real_time()));
        }
        // 本帧没有任何输入字段时，收起隐形输入点并把焦点还给游戏窗口，
        // 保证游玩按键不会被残留的系统输入框吃掉
        #[cfg(target_os = "windows")]
        crate::native_edit::end_of_frame();
        next_frame().await;
    }

    prpr::ui::cleanup_audio();
    Ok(())
}

fn build_global_window_conf(render_opts: Option<&render::RenderOptions>) -> Conf {
    let mut conf = build_conf();
    conf.window_title = "Phira-Vrenxz".to_owned();
    conf.icon = Some(miniquad::conf::Icon {
        small: *include_bytes!("../icon/small"),
        medium: *include_bytes!("../icon/medium"),
        big: *include_bytes!("../icon/big"),
    });

    #[cfg(target_os = "windows")]
    {
        let data = dir::root()
            .ok()
            .and_then(|r| std::fs::read_to_string(std::path::Path::new(&r).join("data.json")).ok())
            .and_then(|s| serde_json::from_str::<Data>(&s).ok());
        // 窗口一律先按普通窗口建出来，全屏由 set_fullscreen_mode 里的
        // 「无边框铺满屏幕」来做。若让 miniquad 直接建成全屏（WS_POPUP），
        // 之后关全屏能恢复的样式就还是全屏那一套，等于被锁死在全屏。
        conf.fullscreen = false;
        conf.platform.swap_interval = Some(
            if data.as_ref().is_some_and(|d| d.config.vsync && !d.config.eff_vsync_off()) { 1 } else { 0 },
        );
    }

    // `--render` 是离屏渲染：窗口只用于创建 GL 上下文，不需要铺满屏幕；
    // 实际输出分辨率由 render 模块的 MSRenderTarget 决定。
    if let Some(opts) = render_opts {
        conf.fullscreen = false;
        conf.window_width = (opts.width / 3).clamp(320, 960) as i32;
        conf.window_height = (opts.height / 3).clamp(180, 540) as i32;
        conf.window_resizable = false;
        conf.platform.swap_interval = Some(0);
        conf.sample_count = 1;
    }

    // 只渲染背景截图模式：按环境变量指定画面尺寸，并强制窗口化。
    if let Some((w, h)) = bgshot::window_size() {
        conf.window_width = w;
        conf.window_height = h;
        conf.fullscreen = false;
    }

    // 调试：PHIRA_WIN_SIZE=1920x1010 指定窗口尺寸，用来复现宽窗口下的版式
    if let Some((w, h)) = std::env::var("PHIRA_WIN_SIZE")
        .ok()
        .and_then(|s| s.split_once(['x', 'X']).map(|(a, b)| (a.trim().to_owned(), b.trim().to_owned())))
        .and_then(|(a, b)| Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?)))
    {
        conf.window_width = w;
        conf.window_height = h;
        conf.fullscreen = false;
    }

    conf
}

#[cfg(target_os = "windows")]
extern "system" {
    fn AllocConsole() -> i32;
    fn FreeConsole() -> i32;
}

#[cfg(target_os = "windows")]
static CONSOLE_ALLOCATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_console_enabled(enabled: bool) {
    #[cfg(target_os = "windows")]
    {
        use std::sync::atomic::Ordering;
        let was_allocated = CONSOLE_ALLOCATED.load(Ordering::SeqCst);
        if enabled && !was_allocated {
            unsafe { AllocConsole(); }
            CONSOLE_ALLOCATED.store(true, Ordering::SeqCst);
        } else if !enabled && was_allocated {
            unsafe { FreeConsole(); }
            CONSOLE_ALLOCATED.store(false, Ordering::SeqCst);
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = enabled;
}

#[no_mangle]
pub extern "C" fn quad_main() {
    // 窗口尺寸必须在创建窗口前确定，所以这里先解析只渲染背景截图的环境变量。
    bgshot::init();
    // Steam 要在开窗之前初始化：overlay 需要先挂钩子，成就/统计也统一走这里
    steam::init();
    let render_opts = render::parse_cli();
    // 无界面导出 Phira 成绩图：`Phira-Vrenxz-main.exe --phira-export <用户 ID/用户名>`
    if let Some(pos) = std::env::args().position(|a| a == "--phira-export") {
        let user = std::env::args()
            .nth(pos + 1)
            .filter(|s| !s.starts_with("--"))
            .unwrap_or_else(phirascore::load_user);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let res = rt.block_on(phirascore::fetch(&user));
        let msg = match res {
            Ok(b30) => match b30image::export(&b30) {
                Ok(p) => format!("ok {}", p.display()),
                Err(e) => format!("export failed: {e:#}"),
            },
            Err(e) => format!("query failed: {e:#}"),
        };
        if let Ok(root) = crate::dir::root() {
            let _ = std::fs::write(format!("{root}/phira_export.log"), &msg);
        }
        eprintln!("{msg}");
        return;
    }
    // 无界面导出成绩图：`Phira-Vrenxz-main.exe --phi-export [global]`
    if std::env::args().any(|a| a == "--phi-export") {
        let global = std::env::args().any(|a| a == "global");
        let token = phiscore::load_token();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let res = rt.block_on(phiscore::fetch(&token, global));
        let msg = match res {
            Ok(b30) => match b30image::export(&b30) {
                Ok(p) => format!("ok {}", p.display()),
                Err(e) => format!("export failed: {e:#}"),
            },
            Err(e) => format!("query failed: {e:#}"),
        };
        if let Ok(root) = crate::dir::root() {
            let _ = std::fs::write(format!("{root}/phi_export.log"), &msg);
        }
        eprintln!("{msg}");
        return;
    }
    // 内置谱面自检：`--probe-builtin`，不开窗、不进游戏，只按游戏内的 `builtin:` 解析
    // 路径把每首内置谱面的 info / 曲绘 / 音频 / 谱面文件读一遍，打出来是哪首读不出来。
    if std::env::args().any(|a| a == "--probe-builtin") {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let res = rt.block_on(async {
            use prpr::fs::FileSystem;
            let zip = crate::scene::open_builtin_level_zip()?;
            let mut zip = zip;
            let mut n = 0;
            for entry in zip.list_dir("") {
                let Some(dir) = entry.strip_suffix('/').filter(|it| !it.is_empty()) else {
                    continue;
                };
                let dir = dir.to_owned();
                let Ok(content) = zip.load_file(&format!("{dir}/Level.json")).await else {
                    continue;
                };
                let Ok(data) = serde_json::from_slice::<Vec<serde_json::Value>>(&content) else {
                    continue;
                };
                let Some(level) = data.iter().find_map(|v| v.get("level").and_then(|l| l.as_str())) else {
                    continue;
                };
                for pez in level.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    n += 1;
                    let path = format!("builtin:{dir}/{pez}");
                    let mut fs = match crate::scene::fs_from_path(&path) {
                        Ok(it) => it,
                        Err(err) => {
                            eprintln!("[PROBE] {path}\n  fs ERR {err:#}");
                            continue;
                        }
                    };
                    let info = match prpr::fs::load_info(fs.as_mut()).await {
                        Ok(it) => it,
                        Err(err) => {
                            eprintln!("[PROBE] {path}\n  info ERR {err:#}");
                            continue;
                        }
                    };
                    let illu = fs.load_file(&info.illustration).await.map(|b| b.len());
                    let music = fs.load_file(&info.music).await.map(|b| b.len());
                    let chart = fs.load_file(&info.chart).await.map(|b| b.len());
                    eprintln!(
                        "[PROBE] {path}\n  name={:?} illu={:?} music={:?} chart={:?}",
                        info.name,
                        illu.as_ref().map_err(|e| format!("{e:#}")),
                        music.as_ref().map_err(|e| format!("{e:#}")),
                        chart.as_ref().map_err(|e| format!("{e:#}")),
                    );
                }
            }
            eprintln!("[PROBE] done, {n} charts");
            Ok::<(), anyhow::Error>(())
        });
        if let Err(err) = res {
            eprintln!("[PROBE] failed: {err:#}");
        }
        return;
    }
    macroquad::Window::from_config(build_global_window_conf(render_opts.as_ref()), async {
        if let Some(opts) = render_opts {
            if let Err(err) = render::run(opts).await {
                eprintln!("render failed: {err:?}");
                error!(?err, "offline render failed");
            }
            return;
        }
        if let Err(err) = the_main().await {
            error!(?err, "global error");
        }
    });
    cleanup_audio();
    steam::shutdown();
}

fn on_pause_resume(pause: bool) {
    sasa::set_global_paused(pause);
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(pause);
    }
}

#[cfg(target_os = "android")]
fn android_jstring_to_string(env: &mut jni::EnvUnowned, s: &jni::objects::JString) -> String {
    use jni::Outcome;
    match env
        .with_env_no_catch(|env| -> jni::errors::Result<String> {
            let s = env.get_string(s)?;
            Ok(s.to_string())
        })
        .into_outcome()
    {
        Outcome::Ok(s) => s,
        _ => String::new(),
    }
}

#[cfg(target_os = "android")]
fn init_rustls_platform_verifier(mut env: EnvUnowned) {
    use jni::Outcome;
    let outcome = env
        .with_env_no_catch(|env| -> jni::errors::Result<()> {
            let ctx_ptr = ndk_context::android_context().context();
            if ctx_ptr.is_null() {
                return Ok(());
            }
            let ctx = unsafe { jni::objects::JObject::from_raw(env, ctx_ptr as jni::sys::jobject) };
            rustls_platform_verifier::android::init_with_env(env, ctx)?;
            Ok(())
        })
        .into_outcome();
    match outcome {
        Outcome::Ok(_) => {
            tracing::info!("rustls-platform-verifier initialized");
        }
        Outcome::Err(err) => {
            tracing::error!("rustls-platform-verifier init failed: {err:?}");
        }
        Outcome::Panic(_) => {}
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_initializeEnvironment(env: EnvUnowned, _class: JClass) {
    unsafe {
        inputbox::backend::Android::initialize_raw(env.as_raw()).unwrap();
    }
    init_rustls_platform_verifier(env);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_prprActivityOnPause(_env: EnvUnowned, _class: JClass) {
    // 后台立即静音：Android 切后台后渲染线程可能被挂起，帧循环里的 main.pause()
    // 不一定来得及跑，直接掐音频回调输出更可靠。
    sasa::set_global_paused(true);
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(true);
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_prprActivityOnResume(_env: EnvUnowned, _class: JClass) {
    sasa::set_global_paused(false);
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(false);
    }
}

/// 窗口焦点变化：拉下通知栏、来电、跳到别的应用都会失焦。
/// 失焦时只发「自动暂停」请求（不冻结帧循环），恢复焦点不自动继续，停在暂停菜单等玩家点「继续」。
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_windowFocusChanged(
    _env: EnvUnowned,
    _class: JClass,
    focused: jni::sys::jboolean,
) {
    if focused as u8 == 0 {
        prpr::scene::request_auto_pause();
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_prprActivityOnDestroy(_env: EnvUnowned, _class: JClass) {
    std::process::exit(0);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setDataPath(mut env: EnvUnowned, _class: JClass, path: JString) {
    let path = android_jstring_to_string(&mut env, &path);
    *DATA_PATH.lock().unwrap() = Some(path);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setTempDir(mut env: EnvUnowned, _class: JClass, path: JString) {
    let path = android_jstring_to_string(&mut env, &path);
    std::env::set_var("TMPDIR", path.clone());
    *CACHE_DIR.lock().unwrap() = Some(path);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setDpi(_env: EnvUnowned, _class: JClass, dpi: jint) {
    prpr::core::DPI_VALUE.store(dpi as _, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setChosenFile(mut env: EnvUnowned, _class: JClass, file: JString) {
    use prpr::scene::CHOSEN_FILE;
    CHOSEN_FILE.lock().unwrap().1 = Some(android_jstring_to_string(&mut env, &file));
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_markImport(_env: EnvUnowned, _class: JClass) {
    use prpr::scene::CHOSEN_FILE;

    CHOSEN_FILE.lock().unwrap().0 = Some("_import".to_owned());
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_markImportRespack(_env: EnvUnowned, _class: JClass) {
    use prpr::scene::CHOSEN_FILE;

    CHOSEN_FILE.lock().unwrap().0 = Some("_import_respack".to_owned());
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_markAutoImport(_env: EnvUnowned, _class: JClass) {
    use prpr::scene::CHOSEN_FILE;

    CHOSEN_FILE.lock().unwrap().0 = Some("_import_auto".to_owned());
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setStartupArgs(
    mut env: EnvUnowned,
    _class: JClass,
    join: JString,
    create: JString,
    server: JString,
) {
    let join = android_jstring_to_string(&mut env, &join);
    let create = android_jstring_to_string(&mut env, &create);
    let server = android_jstring_to_string(&mut env, &server);
    crate::mp::set_pending_room_link(crate::mp::PendingRoomLink {
        join: if join.is_empty() { None } else { Some(join) },
        create: if create.is_empty() { None } else { Some(create) },
        server: if server.is_empty() { None } else { Some(server) },
    });
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_setInputText(mut env: EnvUnowned, _class: JClass, text: JString) {
    use prpr::scene::INPUT_TEXT;
    INPUT_TEXT.lock().unwrap().1 = Some(android_jstring_to_string(&mut env, &text));
}

pub struct HykbCredential {

    pub code: i32,
    pub uid: i64,
    pub nick: String,
    pub access_token: String,
}

impl HykbCredential {

    #[cfg(feature = "hykb")]
    pub fn ok_or_err(self) -> Result<Self> {
        if self.code == 0 {
            Ok(self)
        } else {

            force_logout();
            anyhow::bail!("{}", crate::ttl!("hykb-login-cancelled"))
        }
    }
}

static HYKB_TX: Mutex<Option<tokio::sync::oneshot::Sender<HykbCredential>>> = Mutex::new(None);

#[cfg(all(target_os = "android", feature = "hykb"))]
fn call_activity_void(method: &'static jni::strings::JNIStr) {
    use jni::{jni_sig, objects::JObject, vm::JavaVM};

    JavaVM::singleton()
        .unwrap()
        .attach_current_thread(|env| -> jni::errors::Result<()> {
            let ctx = unsafe { JObject::from_raw(env, ndk_context::android_context().context() as _) };
            env.call_method(ctx, method, jni_sig!("()V"), &[])?;
            Ok(())
        })
        .unwrap();
}

/// Ask the Android shell to pop the HYKB account picker (`MainActivity.hykbSwitchAccount`).
/// Used by the explicit login / switch-account flow.
#[cfg(all(target_os = "android", feature = "hykb"))]
fn request_hykb_login() {
    call_activity_void(jni::jni_str!("hykbSwitchAccount"));
}

#[cfg(not(all(target_os = "android", feature = "hykb")))]
fn request_hykb_login() {}

/// Ask the Android shell to sign in using the cached HYKB account without
/// popping the picker (`MainActivity.hykbLogin`). The credentials the SDK
/// reports flow back through `HYKB_TX`, so the caller can verify them against
/// the restored Phira session. Used by the silent startup restore.
#[cfg(all(target_os = "android", feature = "hykb"))]
fn request_hykb_login_silent() {
    call_activity_void(jni::jni_str!("hykbLogin"));
}

#[cfg(not(all(target_os = "android", feature = "hykb")))]
fn request_hykb_login_silent() {}

/// Tell the native HYKB SDK to sign out (`MainActivity.hykbLogout`). Called when the
/// player logs out from their profile.
#[cfg(all(target_os = "android", feature = "hykb"))]
pub fn hykb_logout() {
    call_activity_void(jni::jni_str!("hykbLogout"));
}

#[cfg(not(all(target_os = "android", feature = "hykb")))]
pub fn hykb_logout() {}

/// Tear down the local session: sign out of the native HYKB SDK, clear the
/// stored account and tokens, then re-sync. Shared by every path that must
/// reject a login — a failed/cancelled HYKB verification, a uid mismatch, or
/// the player logging out from their profile.
pub fn force_logout() {
    hykb_logout();
    get_data_mut().me = None;
    get_data_mut().tokens = None;
    get_data_mut().local_account = false;
    let _ = save_data();
    sync_data();
}

/// Trigger the native HYKB login and await its credentials.
#[allow(unused)]
pub async fn obtain_hykb_credential() -> Result<HykbCredential> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    *HYKB_TX.lock().unwrap() = Some(tx);
    request_hykb_login();
    let cred = rx.await.map_err(|_| anyhow::anyhow!("hykb login cancelled"))?;
    Ok(cred)
}

/// Silently restore the HYKB session from the cached account and await its
/// credentials. Unlike [`obtain_hykb_credential`], this does not pop the account
/// picker; used by the blocking startup check to verify the restored session.
#[allow(unused)]
pub async fn obtain_hykb_credential_silent() -> Result<HykbCredential> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    *HYKB_TX.lock().unwrap() = Some(tx);
    request_hykb_login_silent();
    let cred = rx.await.map_err(|_| anyhow::anyhow!("hykb login cancelled"))?;
    Ok(cred)
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "C" fn Java_quad_1native_QuadNative_hykbLoginCallback(
    mut env: EnvUnowned,
    _class: JClass,
    code: jint,
    uid: jni::sys::jlong,
    nick: JString,
    access_token: JString,
) {
    let nick = android_jstring_to_string(&mut env, &nick);
    let access_token = android_jstring_to_string(&mut env, &access_token);
    if let Some(tx) = HYKB_TX.lock().unwrap().take() {
        let _ = tx.send(HykbCredential {
            code: code as i32,
            uid: uid as i64,
            nick,
            access_token,
        });
    } else if code == 2005 {

    }
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn set_input_text(text: String) {
    use prpr::scene::INPUT_TEXT;
    INPUT_TEXT.lock().unwrap().1 = Some(text);
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn set_chosen_file(file: String) {
    use prpr::scene::CHOSEN_FILE;
    CHOSEN_FILE.lock().unwrap().1 = Some(file);
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn mark_auto_import() {
    use prpr::scene::CHOSEN_FILE;
    CHOSEN_FILE.lock().unwrap().0 = Some("_import_auto".to_owned());
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn on_foreground() {
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(false);
    }
}

#[cfg(target_env = "ohos")]
#[napi]
pub fn on_background() {
    if let Some(tx) = MESSAGES_TX.lock().unwrap().as_mut() {
        let _ = tx.send(true);
    }
}

#[cfg(target_os = "android")]
pub extern "C" fn android_main(app: &mut macroquad::Window) {
    quad_main();
}

#[cfg(target_os = "android")]
#[no_mangle]
pub unsafe extern "C" fn Java_quad_1native_QuadNative_preprocessInput(
    _: *mut std::ffi::c_void,
    _: *const std::ffi::c_void,
    #[allow(dead_code)] motionEvent: ndk_sys::AInputEvent,
    #[allow(dead_code)] f: jni::sys::jfloat,
    #[allow(dead_code)] f2: jni::sys::jfloat,
    #[allow(dead_code)] z: jni::sys::jboolean,
    #[allow(dead_code)] z2: jni::sys::jboolean,
) {

}