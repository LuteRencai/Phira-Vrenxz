prpr_l10n::tl_file!("loading");

use super::{challenge::ChallengeConfig, draw_background, ending::RecordUpdateState, game::GameMode, GameScene, NextScene, Scene};
use crate::{
    config::{Config, DynamicBackgroundMode},
    core::{find_cfg_file, find_effect_file, DynamicBackground, PlaylistCfg, RealtimeFx, RealtimePlaylist, Resource},
    ext::{
        draw_parallelogram, get_viewport, poll_future, screen_aspect, semi_black, LocalTask,
        SafeTexture, ScaleType, BLACK_TEXTURE,
    },
    fs::FileSystem,
    info::ChartInfo,
    judge::Judge,
    scene::SimpleRecord,
    task::Task,
    time::TimeManager,
    ui::{Ui, PREFER_REDUCED_MOTION},
};
use ::rand::{seq::SliceRandom, thread_rng};
use anyhow::{Context, Result};
use macroquad::prelude::*;
use regex::Regex;
use std::{
    rc::Rc,
    sync::{atomic::Ordering, Arc},
};

const BEFORE_TIME: f32 = 1.0;
const TRANSITION_TIME: f32 = 1.4;
const WAIT_TIME: f32 = 0.4;

const ENTER_BG_TIME: f32 = 0.20;
const ENTER_PANEL_DELAY: f32 = 0.06;
const ENTER_PANEL_TIME: f32 = 0.22;
const ENTER_COVER_DELAY: f32 = 0.10;
const ENTER_COVER_TIME: f32 = 0.22;

const PANEL_IN_OFFSET: f32 = 0.;

/// 从谱面库切进加载页的「斜切擦除」：总时长 + 斜边斜率（像素 dx/dy，"/" 形，上端更靠右）
const WIPE_TIME: f32 = 0.38;
const WIPE_SLANT: f32 = 0.27;

// ===== 与谱面库（Phira-Vrenxz charts_view.rs）一致的 2560×1440 布局 =====
// 加载页的曲绘与曲目信息卡默认沿用谱面库选中项的几何与字号，斜切擦除揭开时两页能对齐。
const LIB_W: f32 = 2560.;
const LIB_H: f32 = 1440.;
/// 曲绘斜切四边形：包围盒 (1131,330)-(2304,955)，四个顶点来自谱面库 COVER_POLY
const LIB_COVER_BOX: (f32, f32, f32, f32) = (1131., 330., 1173., 625.);
const LIB_COVER_QUAD: [(f32, f32); 4] = [(0.14237, 0.0), (1.0, 0.0), (0.86019, 1.0), (0.0, 1.0)];
/// 曲目信息板（谱面库 SEL_BOARD：849×170 @ (309,515)）
const LIB_BOARD: (f32, f32, f32, f32) = (309., 515., 849., 170.);
const LIB_BOARD_QUAD: [(f32, f32); 4] = [(0.0518, 0.0), (0.9988, 0.0), (0.9435, 0.9941), (0.0024, 1.0)];
/// 难度块（谱面库 SEL_DIFF：220×182 @ (916,508)），按信息板相对坐标给出
const LIB_DIFF_REL: (f32, f32, f32, f32) = (0.71496, -0.04118, 0.25913, 1.07059);
const LIB_DIFF_QUAD: [(f32, f32); 4] = [(0.2243, 0.0079), (0.9970, 0.0044), (0.7827, 0.9945), (0.0028, 0.9945)];

fn quad_path(rect: Rect, quad: &[(f32, f32); 4]) -> lyon::path::Path {
    use lyon::math::point;
    let mut b = lyon::path::Path::builder();
    b.begin(point(rect.x + quad[0].0 * rect.w, rect.y + quad[0].1 * rect.h));
    for &(qx, qy) in &quad[1..] {
        b.line_to(point(rect.x + qx * rect.w, rect.y + qy * rect.h));
    }
    b.close();
    b.build()
}

fn fit_size(ui: &mut Ui, text: &str, size: f32, max_w: f32) -> f32 {
    if max_w <= 0. {
        return size;
    }
    let w = ui.text(text).size(size).measure().w;
    if w <= max_w || w <= 1e-6 || size <= 0.041 {
        size
    } else {
        // 与谱面库 fit_text_size 同一公式：字形缩放与 (size - 0.04) 成正比
        0.04 + (size - 0.04) * (max_w / w)
    }
}

/// 斜切擦除入场的运行状态：渲染先画进离屏 RenderTarget，再由 Main 按斜切形状合成到谱面库上
struct WipeIn {
    rt: RenderTarget,
    start: f32,
    p: f32,
}

/// 复用的整屏离屏 RenderTarget：避免每次切加载页都新分配一张全屏纹理卡一下，也避免每次漏掉旧纹理
static WIPE_RT: std::sync::Mutex<Option<(u32, u32, RenderTarget)>> = std::sync::Mutex::new(None);

fn wipe_render_target(w: u32, h: u32) -> RenderTarget {
    let mut cache = WIPE_RT.lock().unwrap();
    if let Some((cw, ch, rt)) = *cache {
        if cw == w && ch == h {
            return rt;
        }
        rt.delete();
    }
    let rt = render_target(w, h);
    *cache = Some((w, h, rt));
    rt
}

/// 加载页难度块上显示的数字：和选谱页/列表同一口径，优先取 `level` 串里的数字
/// （如 "AT Lv.17" → 17）。个别谱面 info.yml 的 `difficulty` 数值写错（例如 level 写
/// AT Lv.17 但 difficulty=10.0），只看 difficulty 会让加载页显示成错的那个数字。
pub fn difficulty_number(level: &str, difficulty: f32) -> u32 {
    let s = level.trim();
    let parsed = s.to_ascii_lowercase().find("lv.").and_then(|i| {
        let rest = s[i + 3..].trim_start();
        let num: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let num = num.trim_end_matches('.');
        if num.is_empty() {
            None
        } else {
            num.parse::<f32>().ok().filter(|v| v.is_finite())
        }
    });
    let v = parsed.unwrap_or(difficulty);
    if v.is_finite() && v > 0. {
        v as u32
    } else {
        0
    }
}

fn fade(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}


static LOADING_ART_ROOT: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

pub fn set_loading_art_root(path: std::path::PathBuf) {
    if let Ok(mut v) = LOADING_ART_ROOT.lock() {
        *v = Some(path);
    }
}

pub(crate) fn random_local_chart_art() -> Option<SafeTexture> {
    let root_buf = LOADING_ART_ROOT.lock().ok().and_then(|v| v.clone()).unwrap_or_else(|| std::path::PathBuf::from("data/charts"));
    let root = root_buf.as_path();
    let mut files = Vec::new();
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| {
                matches!(x.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp")
            }) {
                out.push(p);
            }
        }
    }
    walk(root, &mut files);
    if files.is_empty() { return None; }
    let preferred: Vec<_> = files.iter().filter(|p| {
        let n = p.file_name().and_then(|x| x.to_str()).unwrap_or_default().to_ascii_lowercase();
        n.contains("illustration") || n.contains("background")
    }).cloned().collect();
    let files = if preferred.is_empty() { files } else { preferred };
    let idx = (macroquad::rand::gen_range(0, files.len() as i32)) as usize;
    let data = std::fs::read(&files[idx]).ok()?;
    let img = image::load_from_memory(&data).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(Texture2D::from_rgba8(w as u16, h as u16, &img).into())
}


pub(crate) fn fixed_chart_art() -> Option<SafeTexture> {
    for path in ["assets/backgrounds/background.jpg", "assets/challenge_web/3.png"] {
        if let Ok(data) = std::fs::read(path) {
            if let Ok(img) = image::load_from_memory(&data) {
                let img = img.to_rgba8();
                let (w, h) = img.dimensions();
                return Some(Texture2D::from_rgba8(w as u16, h as u16, &img).into());
            }
        }
    }
    None
}

fn draw_illustration(tex: Texture2D, x: f32, y: f32, w: f32, h: f32, color: Color) -> Rect {
    let scale = 0.076;
    let w = scale * 13. * w;
    let h = scale * 7. * h;
    let r = Rect::new(x - w / 2., y - h / 2., w, h);
    let tex_ratio = tex.width() / tex.height();
    let rect_ratio = w / h;
    let tex_rect = if tex_ratio > rect_ratio {
        let new_w = rect_ratio / tex_ratio;
        Rect::new((1. - new_w) / 2., 0., new_w, 1.)
    } else {
        let new_h = tex_ratio / rect_ratio;
        Rect::new(0., (1. - new_h) / 2., 1., new_h)
    };
    draw_parallelogram(r, Some((tex, tex_rect)), color, true);
    r
}

pub type UploadFn = Arc<dyn Fn(Vec<u8>) -> Task<Result<RecordUpdateState>>>;
pub type UpdateFn = Box<dyn FnMut(f64, &mut Resource, &mut Judge) + Send>;

#[derive(Clone, Copy, Debug)]
pub struct FinishedStats {
    pub score: u32,
    pub accuracy: f32,
    pub full_combo: bool,
    pub max_combo: u32,
    pub perfect: u32,
    pub good: u32,
    pub bad: u32,
    pub miss: u32,
}
pub type SaveFn = Box<dyn Fn(FinishedStats) -> Result<()> + Send>;

#[derive(Clone)]
pub struct BasicPlayer {
    pub avatar: Option<SafeTexture>,
    pub id: i32,
    pub rks: f32,
    pub historic_best: u32,
}

/// 加载页的背景/曲绘/动态背景材料（不含谱面本身；谱面在 GameScene::new_preview 里加载）
struct ArtPart {
    background: SafeTexture,
    illustration: SafeTexture,
    dynamic_bg: Option<DynamicBackground>,
    realtime_bg: Option<RealtimePlaylist>,
}

/// 先进加载页再加载：等曲绘材料备好后再构建 GameScene 的材料
struct PendingGame {
    mode: GameMode,
    info: ChartInfo,
    config: Config,
    player: Option<BasicPlayer>,
    upload_fn: Option<UploadFn>,
    update_fn: Option<UpdateFn>,
    save_fn: Option<SaveFn>,
    preview_mode: bool,
    interrupt: Option<Arc<std::sync::atomic::AtomicBool>>,
    challenge: Option<ChallengeConfig>,
}

pub struct LoadingScene {
    info: ChartInfo,
    background: SafeTexture,
    illustration: SafeTexture,
    pub load_task: LocalTask<Result<GameScene>>,
    /// 先进加载页再加载：进页之后才解码曲绘/做模糊/建动态背景的后台任务
    art_task: LocalTask<Result<(ArtPart, Box<dyn FileSystem>)>>,
    /// 曲绘材料好了之后用来构建 GameScene 的材料
    pending_game: Option<Box<PendingGame>>,
    next_scene: Option<NextScene>,
    finish_time: f32,

    enter_time: Option<f32>,
    target: Option<RenderTarget>,
    wipe_in: bool,
    wipe: Option<WipeIn>,
    charter: String,
}

impl LoadingScene {
    pub const TOTAL_TIME: f32 = BEFORE_TIME + TRANSITION_TIME + WAIT_TIME;

    #[allow(clippy::too_many_arguments)]
    pub async fn new(
        mode: GameMode,
        info: ChartInfo,
        config: Config,
        fs: Box<dyn FileSystem>,
        player: Option<BasicPlayer>,
        get_size_fn: Option<Rc<dyn Fn() -> (u32, u32)>>,
        upload_fn: Option<UploadFn>,
        update_fn: Option<UpdateFn>,
        save_fn: Option<SaveFn>,
        preload: Option<(SafeTexture, SafeTexture, crate::core::Color)>,
        challenge: Option<ChallengeConfig>,
    ) -> Result<Self> {
        Self::new_preview(
            mode,
            info,
            config,
            fs,
            player,
            get_size_fn,
            upload_fn,
            update_fn,
            save_fn,
            preload,
            false,
            None,
            challenge,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn new_preview(
        mode: GameMode,
        mut info: ChartInfo,
        config: Config,
        mut fs: Box<dyn FileSystem>,
        player: Option<BasicPlayer>,
        get_size_fn: Option<Rc<dyn Fn() -> (u32, u32)>>,
        upload_fn: Option<UploadFn>,
        update_fn: Option<UpdateFn>,
        save_fn: Option<SaveFn>,
        preload: Option<(SafeTexture, SafeTexture, crate::core::Color)>,
        preview_mode: bool,
        interrupt: Option<Arc<std::sync::atomic::AtomicBool>>,
        challenge: Option<ChallengeConfig>,
    ) -> Result<Self> {
        if config.dynamic_background != DynamicBackgroundMode::Off {
            info.dynamic_background = config.dynamic_background.as_u8();
        }
        let _get_size_fn = get_size_fn.unwrap_or_else(|| Rc::new(|| (screen_width() as u32, screen_height() as u32)));
        if info.tip.is_none() {
            info.tip = Some(crate::config::TIPS.choose(&mut thread_rng()).unwrap().to_owned());
        }
        let ArtPart {
            background,
            illustration,
            dynamic_bg,
            realtime_bg,
        } = Self::prepare_art(&mut fs, &info, None).await;
        let info_for_scene = info.clone();
        let background_for_scene = background.clone();
        let illustration_for_scene = illustration.clone();
        let future = Box::pin(async move {
            let mut scene = GameScene::new_preview(
                mode,
                info_for_scene,
                config,
                fs,
                player,
                background_for_scene,
                illustration_for_scene,
                upload_fn,
                update_fn,
                save_fn,
                preview_mode,
                interrupt,
                false,
                challenge,
            )
            .await?;
            scene.dynamic_bg = dynamic_bg;
            scene.realtime_bg = realtime_bg;
            Ok(scene)
        });
        let charter = Regex::new(r"\[!:[0-9]+:([^:]*)\]").unwrap().replace_all(&info.charter, "$1").to_string();
        Ok(Self {
            info,
            background,
            illustration,
            load_task: Some(future),
            art_task: None,
            pending_game: None,
            next_scene: None,
            finish_time: f32::INFINITY,
            enter_time: None,
            target: None,
            wipe_in: false,
            wipe: None,
            charter,
        })
    }

    /// 先进加载页再加载：构造时不做曲绘解码/模糊等重活，官方加载页立刻就能显示出来；
    /// 曲绘、动态背景和谱面（GameScene）都在进加载页之后由后台任务加载。
    /// `preload` 是选谱页已经解好的 (模糊背景, 曲绘) 贴图，加载页第一帧直接拿来占位。
    #[allow(clippy::too_many_arguments)]
    pub fn new_loading_first(
        mode: GameMode,
        mut info: ChartInfo,
        config: Config,
        mut fs: Box<dyn FileSystem>,
        player: Option<BasicPlayer>,
        upload_fn: Option<UploadFn>,
        update_fn: Option<UpdateFn>,
        save_fn: Option<SaveFn>,
        preload: Option<(SafeTexture, SafeTexture)>,
        preview_mode: bool,
        interrupt: Option<Arc<std::sync::atomic::AtomicBool>>,
        challenge: Option<ChallengeConfig>,
    ) -> Self {
        if config.dynamic_background != DynamicBackgroundMode::Off {
            info.dynamic_background = config.dynamic_background.as_u8();
        }
        if info.tip.is_none() {
            info.tip = Some(crate::config::TIPS.choose(&mut thread_rng()).unwrap().to_owned());
        }
        // 谱面库已经解好的曲绘/模糊背景直接复用，不再重复解码+高斯模糊（这一步很重，会卡过场）
        let preload_for_art = preload.as_ref().map(|(bg, illu)| (bg.clone(), illu.clone()));
        let (background, illustration) = match preload {
            Some((bg, illu)) => (bg, illu),
            None => (BLACK_TEXTURE.clone(), BLACK_TEXTURE.clone()),
        };
        let charter = Regex::new(r"\[!:[0-9]+:([^:]*)\]").unwrap().replace_all(&info.charter, "$1").to_string();
        let pending = PendingGame {
            mode,
            info: info.clone(),
            config,
            player,
            upload_fn,
            update_fn,
            save_fn,
            preview_mode,
            interrupt,
            challenge,
        };
        let art_info = info.clone();
        let art_task: LocalTask<Result<(ArtPart, Box<dyn FileSystem>)>> = Some(Box::pin(async move {
            let part = Self::prepare_art(&mut fs, &art_info, preload_for_art).await;
            Ok::<_, anyhow::Error>((part, fs))
        }));
        Self {
            info,
            background,
            illustration,
            load_task: None,
            art_task,
            pending_game: Some(Box::new(pending)),
            next_scene: None,
            finish_time: f32::INFINITY,
            enter_time: None,
            target: None,
            wipe_in: false,
            wipe: None,
            charter,
        }
    }

    /// 进入加载页时播出「斜切擦除」入场（从谱面库进来时用）
    #[must_use]
    pub fn with_wipe(mut self) -> Self {
        self.wipe_in = true;
        self
    }

    async fn load_art_textures(fs: &mut Box<dyn FileSystem>, path: &str) -> Result<(Texture2D, Texture2D)> {
        let image = image::load_from_memory(&fs.load_file(path).await?).context("Failed to decode image")?;
        let (w, h) = (image.width(), image.height());

        let max_w = 1920.0;
        let scale = (max_w / w as f32).min(1.0);
        let (sw, sh) = ((w as f32 * scale) as u32, (h as f32 * scale) as u32);
        let scaled = image.resize_exact(sw, sh, image::imageops::FilterType::Triangle);
        let original_rgba = scaled.to_rgba8();

        let blur_scale = (1280.0 / sw as f32).min(1.0);
        let (bw, bh) = ((sw as f32 * blur_scale) as u32, (sh as f32 * blur_scale) as u32);
        let blurred = scaled.resize_exact(bw, bh, image::imageops::FilterType::Triangle);
        let blurred_rgb = blurred.to_rgb8();
        let mut pixel_data: Vec<[u8; 3]> = blurred_rgb
            .chunks_exact(3)
            .map(|chunk| [chunk[0], chunk[1], chunk[2]])
            .collect();
        fastblur::gaussian_blur(&mut pixel_data, bw as _, bh as _, 50.0);
        let blurred_rgb_u8: Vec<u8> = pixel_data
            .into_iter()
            .flat_map(|pixel| pixel.to_vec())
            .collect();

        let mut blurred_rgba = Vec::with_capacity(bw as usize * bh as usize * 4);
        for chunk in blurred_rgb_u8.chunks_exact(3) {
            blurred_rgba.extend_from_slice(chunk);
            blurred_rgba.push(255);
        }

        Ok((
            Texture2D::from_rgba8(sw as _, sh as _, &original_rgba),
            Texture2D::from_image(&Image {
                width: bw as u16,
                height: bh as u16,
                bytes: blurred_rgba,
            }),
        ))
    }

    /// 解码曲绘、生成模糊背景、加载实时演算 / 动态背景（比较重，先进加载页路径放到进页后再做）
    async fn prepare_art(fs: &mut Box<dyn FileSystem>, info: &ChartInfo, preload: Option<(SafeTexture, SafeTexture)>) -> ArtPart {
        let (illustration, background): (SafeTexture, SafeTexture) = if let Some((bg, illu)) = preload {
            // 外面传进来的是 (模糊背景, 曲绘)，顺序和这里相反
            (illu, bg)
        } else {
            let background = match Self::load_art_textures(fs, &info.illustration).await {
                Ok((ill, bg)) => Some((ill, bg)),
                Err(err) => {
                    warn!("Failed to load background: {:?}", err);
                    None
                }
            };
            background
                .map(|(ill, back)| (ill.into(), back.into()))
                .unwrap_or_else(|| (BLACK_TEXTURE.clone(), BLACK_TEXTURE.clone()))
        };
        // 谱面内 .cfg 播放列表优先，其次单个 .pbfx；都没有时按设置走曲绘动态背景
        let roots = fs.list_root().unwrap_or_default();
        let realtime_bg: Option<RealtimePlaylist> = if let Some(cfg_name) = find_cfg_file(&roots) {
            match Self::load_playlist(fs.as_mut(), &cfg_name).await {
                Ok(playlist) => Some(playlist),
                Err(err) => {
                    warn!("failed to load realtime playlist: {err:?}");
                    match find_effect_file(&roots) {
                        Some(name) => match Self::load_realtime(fs.as_mut(), &name).await {
                            Ok(playlist) => Some(playlist),
                            Err(err) => {
                                warn!("failed to load realtime background: {err:?}");
                                None
                            }
                        },
                        None => None,
                    }
                }
            }
        } else if let Some(name) = find_effect_file(&roots) {
            match Self::load_realtime(fs.as_mut(), &name).await {
                Ok(playlist) => Some(playlist),
                Err(err) => {
                    warn!("failed to load realtime background: {err:?}");
                    None
                }
            }
        } else if info.dynamic_background >= 3 {
            // 「舞萌即时演算」：谱面没带 .pbfx 时用内置参数表跑同一套实时演算
            Some(RealtimePlaylist::single(RealtimeFx::default(), get_viewport()))
        } else {
            None
        };

        let dynamic_bg = if realtime_bg.is_some() {
            None
        } else if info.dynamic_background > 0 {
            match fs.load_file(&info.illustration).await {
                Ok(bytes) => match image::load_from_memory(&bytes) {
                    Ok(image) => match DynamicBackground::new(
                        info.dynamic_background,
                        &image,
                        info.background_dim,
                        get_viewport(),
                    ) {
                        Ok(dbg) => Some(dbg),
                        Err(err) => {
                            warn!("failed to create dynamic background: {err:?}");
                            None
                        }
                    },
                    Err(err) => {
                        warn!("failed to decode dynamic background image: {err:?}");
                        None
                    }
                },
                Err(err) => {
                    warn!("failed to load dynamic background image: {err:?}");
                    None
                }
            }
        } else {
            None
        };
        ArtPart {
            background,
            illustration,
            dynamic_bg,
            realtime_bg,
        }
    }

    /// 读取谱面内的 `.pbfx` 实时演算效果并创建（单效果）播放列表。
    async fn load_realtime(fs: &mut dyn FileSystem, name: &str) -> Result<RealtimePlaylist> {
        let data = fs.load_file(name).await.with_context(|| format!("failed to load {name}"))?;
        RealtimePlaylist::load_single(&data, get_viewport())
    }

    /// 读取 `.cfg` 播放列表，并加载其引用的全部 `.pbfx`。
    async fn load_playlist(fs: &mut dyn FileSystem, name: &str) -> Result<RealtimePlaylist> {
        let bytes = fs.load_file(name).await.with_context(|| format!("failed to load {name}"))?;
        let cfg = PlaylistCfg::parse(&String::from_utf8_lossy(&bytes))?;
        let mut effects = Vec::new();
        for file in &cfg.files {
            match fs.load_file(file).await {
                Ok(data) => match serde_json::from_slice::<RealtimeFx>(&data) {
                    Ok(fx) => effects.push(fx),
                    Err(err) => warn!("failed to parse {file}: {err:?}"),
                },
                Err(err) => warn!("failed to load {file}: {err:?}"),
            }
        }
        anyhow::ensure!(!effects.is_empty(), "no valid .pbfx referenced by {name}");
        RealtimePlaylist::new(cfg, effects, get_viewport())
    }

    /// HUD 编辑：加载页示例预览。不加载任何谱面、不进入游戏，纯示例数据供编辑器拖拽布局；
    /// load_task 置空后场景会一直停留在加载页（finish_time 无穷），点返回即回主菜单。
    /// Offline-render loading screen: real chart art and info, but no load task
    /// and an infinite finish time so it stays on screen for a fixed duration.
    pub fn render_preview(
        mut info: ChartInfo,
        background: SafeTexture,
        illustration: SafeTexture,
        tip: Option<String>,
    ) -> Self {
        if let Some(tip) = tip {
            info.tip = if tip.trim().is_empty() { None } else { Some(tip) };
        }
        if info.tip.is_none() {
            info.tip = Some(crate::config::TIPS.choose(&mut thread_rng()).unwrap().to_owned());
        }
        let charter = Regex::new(r"\[!:[0-9]+:([^:]*)\]")
            .unwrap()
            .replace_all(&info.charter, "$1")
            .to_string();
        Self {
            info,
            background,
            illustration,
            load_task: None,
            art_task: None,
            pending_game: None,
            next_scene: None,
            finish_time: f32::INFINITY,
            enter_time: None,
            target: None,
            wipe_in: false,
            wipe: None,
            charter,
        }
    }

    pub fn hud_preview() -> Self {
        let mut info = ChartInfo::default();
        info.name = "示例谱面".to_owned();
        info.difficulty = 15.0;
        info.level = "IN 15".to_owned();
        info.charter = "Demo".to_owned();
        info.composer = "Demo".to_owned();
        info.illustrator = "Demo".to_owned();
        info.tip = Some(crate::config::TIPS.choose(&mut thread_rng()).unwrap().to_owned());
        let charter = Regex::new(r"\[!:[0-9]+:([^:]*)\]").unwrap().replace_all(&info.charter, "$1").to_string();
        Self {
            info,
            background: BLACK_TEXTURE.clone(),
            illustration: BLACK_TEXTURE.clone(),
            load_task: None,
            art_task: None,
            pending_game: None,
            next_scene: None,
            finish_time: f32::INFINITY,
            enter_time: None,
            target: None,
            wipe_in: false,
            wipe: None,
            charter,
        }
    }
}

impl Scene for LoadingScene {
    fn enter(&mut self, tm: &mut TimeManager, target: Option<RenderTarget>) -> Result<()> {
        self.enter_time = Some(tm.now() as f32);
        self.target = target;
        if self.wipe_in && target.is_none() && !PREFER_REDUCED_MOTION.load(Ordering::Relaxed) {
            let w = screen_width().max(1.0) as u32;
            let h = screen_height().max(1.0) as u32;
            self.wipe = Some(WipeIn {
                rt: wipe_render_target(w, h),
                start: tm.now() as f32,
                p: 0.,
            });
        } else {
            self.wipe = None;
        }
        Ok(())
    }

    fn wipe_overlay(&self) -> Option<(f32, f32, Texture2D)> {
        let w = self.wipe.as_ref()?;
        if w.p >= 1. {
            return None;
        }
        Some((w.p, WIPE_SLANT, w.rt.texture))
    }

    fn touch(&mut self, _tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        if crate::hud::edit_active() {
            crate::hud::editor_touch(touch);
            return Ok(true);
        }
        Ok(false)
    }

    fn update(&mut self, tm: &mut TimeManager) -> Result<()> {
        if crate::hud::edit_active() {
            if let Some(p) = crate::hud::take_goto() {
                if p != crate::hud::PageId::Loading {
                    crate::hud::request_goto(p);
                    self.next_scene = Some(NextScene::Pop);
                }
            }
        }
        if let Some(future) = self.load_task.as_mut() {
            loop {
                match poll_future(future.as_mut()) {
                    None => {
                        if self.target.is_none() {
                            break;
                        }
                        std::thread::yield_now();
                    }
                    Some(game_scene) => {

                        self.load_task = None;
                        self.next_scene =
                            Some(game_scene.map_or_else(|e| NextScene::PopWithResult(Box::new(e)), |it| NextScene::Replace(Box::new(it))));
                        self.finish_time = tm.now() as f32 + BEFORE_TIME;
                        break;
                    }
                }
            }
        }
        // 先进加载页再加载：进页后先解曲绘/背景（曲绘解码+模糊），完成后再开始加载谱面
        if self.art_task.is_some() {
            // 先让加载页的入场动画画几帧，再去干解码曲绘这类重活
            let now = tm.now() as f32;
            // 擦除过场期间别干解码曲绘这种重活（会卡动画），等过场播完再开始
            let wipe_wait = self.wipe_in && !PREFER_REDUCED_MOTION.load(Ordering::Relaxed);
            let wait_secs = if wipe_wait { WIPE_TIME + 0.08 } else { 0.10 };
            let wait = self.enter_time.is_some_and(|e| now - e < wait_secs);
            if !wait {
                if let Some(task) = &mut self.art_task {
                    if let Some(res) = poll_future(task.as_mut()) {
                        self.art_task = None;
                        match res {
                            Ok((art, fs)) => {
                                self.background = art.background.clone();
                                self.illustration = art.illustration.clone();
                                if let Some(p) = self.pending_game.take() {
                                    let PendingGame {
                                        mode,
                                        info,
                                        config,
                                        player,
                                        upload_fn,
                                        update_fn,
                                        save_fn,
                                        preview_mode,
                                        interrupt,
                                        challenge,
                                    } = *p;
                                    let background_for_scene = art.background;
                                    let illustration_for_scene = art.illustration;
                                    let dynamic_bg = art.dynamic_bg;
                                    let realtime_bg = art.realtime_bg;
                                    self.load_task = Some(Box::pin(async move {
                                        let mut scene = GameScene::new_preview(
                                            mode,
                                            info,
                                            config,
                                            fs,
                                            player,
                                            background_for_scene,
                                            illustration_for_scene,
                                            upload_fn,
                                            update_fn,
                                            save_fn,
                                            preview_mode,
                                            interrupt,
                                            false,
                                            challenge,
                                        )
                                        .await?;
                                        scene.dynamic_bg = dynamic_bg;
                                        scene.realtime_bg = realtime_bg;
                                        Ok(scene)
                                    }));
                                }
                            }
                            Err(err) => {
                                self.next_scene = Some(NextScene::PopWithResult(Box::new(err)));
                                self.finish_time = tm.now() as f32 + BEFORE_TIME;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn render(&mut self, tm: &mut TimeManager, ui: &mut Ui) -> Result<()> {
        let asp = screen_aspect();
        let top = 1. / asp;
        let now = tm.now() as f32;
        // 斜切擦除进行中先画进离屏 RenderTarget，由 Main 合成到下面的谱面库上；到 1 后直接画屏幕
        if let Some(w) = self.wipe.as_mut() {
            // 先快后慢（ease-out），和官方录屏里边界位置的变化一致，起步更利落
            let t = ((now - w.start) / WIPE_TIME).clamp(0., 1.);
            w.p = 1. - (1. - t).powi(3);
            if w.p >= 1. {
                self.wipe = None;
            }
        }
        let cam_target = self.wipe.as_ref().map(|w| w.rt).or(self.target);
        let intern = unsafe { get_internal_gl() };
        let gl = intern.quad_gl;
        set_camera(&Camera2D {
            zoom: vec2(1., -asp),
            render_target: cam_target,
            ..Default::default()
        });
        crate::hud::set_cur_page(crate::hud::PageId::Loading);
        crate::hud::begin_frame();

        let enter = (now - self.enter_time.unwrap_or(now)).max(0.);
        let ease = |p: f32| 1. - (1. - p).powi(3);
        let seg = |delay: f32, dur: f32| {
            if PREFER_REDUCED_MOTION.load(Ordering::Relaxed) {
                1.
            } else {
                ease(((enter - delay) / dur).clamp(0., 1.))
            }
        };
        let bg_p = seg(0., ENTER_BG_TIME);
        let bg_off = 0.;
        let mut panel_p = seg(ENTER_PANEL_DELAY, ENTER_PANEL_TIME);
        let mut cover_p = seg(ENTER_COVER_DELAY, ENTER_COVER_TIME);
        // 走斜切擦除进场时，序列已由擦除完成——曲绘与信息卡直接到位（位置大小与谱面库一致，揭开即对上）
        if self.wipe_in && !PREFER_REDUCED_MOTION.load(Ordering::Relaxed) {
            panel_p = 1.;
            cover_p = 1.;
        }
        let panel_off = PANEL_IN_OFFSET * (1. - panel_p);
        // Phigros 式分级入场：曲名卡与曲绘同时进 → 难度块抽出 → 谱师 / 画师 → Tip → Loading
        let _diff_p = seg(ENTER_PANEL_DELAY, 0.14);
        let chart_p = seg(0.38, 0.35);
        let illu_p = seg(0.66, 0.35);
        let tip_p = seg(0.88, 0.35);
        let load_p = seg(0.88, 0.35);

        ui.fill_rect(Rect::new(-1., -top, 2., top * 2.), semi_black(0.55));

        if bg_off != 0. {
            gl.push_model_matrix(Mat4::from_translation(vec3(bg_off, 0., 0.)));
        }
        draw_background(*self.background);
        if bg_off != 0. {
            gl.pop_model_matrix();
        }

        let dx = if now > self.finish_time {
            let p = ((now - self.finish_time) / TRANSITION_TIME).min(1.);
            p.powi(3) * 2.
        } else {
            0.
        };
        if dx != 0. {
            gl.push_model_matrix(Mat4::from_translation(vec3(dx, 0., 0.)));
        }

        let srect = ui.screen_rect();
        let csx = srect.w / LIB_W;
        let csy = srect.h / LIB_H;
        let lx = |x: f32| srect.x + x * csx;
        let ty = |y: f32| srect.y + y * csy;
        let em = |v: f32| 0.04 + v * csx * 12.5;

        // 曲绘：默认尺寸与位置 1:1 对齐谱面库选中项（斜切平行四边形 @ (1131,330)-(2304,955)），
        // 斜切擦除揭开时与下面的谱面库曲绘重合；HUD 自定义仍可移动 / 缩放
        let cover_default = Rect::new(lx(LIB_COVER_BOX.0), ty(LIB_COVER_BOX.1), LIB_COVER_BOX.2 * csx, LIB_COVER_BOX.3 * csy);
        let cover_slot = crate::hud::slot_or(ui, "loading", "cover", crate::hud::Cap(true, true, true), cover_default);
        let cover_path = quad_path(cover_slot, &LIB_COVER_QUAD);
        ui.fill_path(
            &cover_path,
            (*self.illustration, cover_slot, ScaleType::CropCenter, fade(WHITE, cover_p)),
        );

        // 曲名卡（含难度块）：点开始那一刻从屏幕左边缘滑出来，整块仍是斜切的平行四边形
        if panel_off != 0. {
            gl.push_model_matrix(Mat4::from_translation(vec3(panel_off, 0., 0.)));
        }
        let a = panel_p;
        // HUD 自定义：曲目信息块（默认与谱面库选中项信息板 SEL_BOARD 同尺寸同位置，可移动 / 缩放）
        let board_default = Rect::new(lx(LIB_BOARD.0), ty(LIB_BOARD.1), LIB_BOARD.2 * csx, LIB_BOARD.3 * csy);
        let main = crate::hud::slot_or(ui, "loading", "info", crate::hud::Cap(true, true, true), board_default);
        // 字号 / 尺寸随槽位缩放（默认槽位 k = 1，即谱面库原尺寸）
        let k = (main.h / (LIB_BOARD.3 * csy)).max(0.01);
        ui.fill_path(&quad_path(main, &LIB_BOARD_QUAD), fade(semi_black(0.7019), a));

        // 歌名：谱面库 TL (379,581)，em 59；相对信息板 (0.08245, 0.38824)
        // 塞不下时自动缩字号把全名显示出来，不截成省略号
        let title_max = main.w * 540. / 849.;
        let title_sz = fit_size(ui, &self.info.name, em(59.) * k, title_max);
        ui.text(&self.info.name)
            .pos(main.x + main.w * 0.08245, main.y + main.h * 0.38824)
            .anchor(0., 0.5)
            .size(title_sz)
            .color(fade(WHITE, a))
            .draw();

        // 作曲家：谱面库 (379,642)，em 34；相对信息板 (0.08245, 0.74706)
        let composer_sz = fit_size(ui, &self.info.composer, em(34.) * k, title_max);
        ui.text(&self.info.composer)
            .pos(main.x + main.w * 0.08245, main.y + main.h * 0.74706)
            .anchor(0., 0.5)
            .size(composer_sz)
            .color(fade(Color::new(1., 1., 1., 0.92), a))
            .draw();

        // 难度块：谱面库 SEL_DIFF @ (916,508) 220×182；相对信息板 (0.71496, -0.04118, 0.25913, 1.07059)
        let (rx, ry, rw, rh) = LIB_DIFF_REL;
        let sub = Rect::new(main.x + main.w * rx, main.y + main.h * ry, main.w * rw, main.h * rh);
        ui.fill_path(&quad_path(sub, &LIB_DIFF_QUAD), fade(WHITE, a));
        let dark = fade(Color::new(0.05, 0.05, 0.06, 1.), a);
        if a > 0. {
            // 难度数：谱面库中心 (1030,585.5)，em 72（白块塞不下自动缩字号）
            let num = difficulty_number(&self.info.level, self.info.difficulty).to_string();
            let num_sz = fit_size(ui, &num, em(72.) * k, sub.w * 180. / 220.);
            ui.text(&num)
                .pos(main.x + main.w * 0.84923, main.y + main.h * 0.41471)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(num_sz)
                .color(dark)
                .draw();
            // 难度名：谱面库中心 (1034.5,635)，em 27
            let label = self.info.level.split_whitespace().next().unwrap_or_default();
            if !label.is_empty() {
                let label_sz = fit_size(ui, label, em(27.) * k, sub.w * 150. / 220.);
                ui.text(label)
                    .pos(main.x + main.w * 0.85453, main.y + main.h * 0.70588)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(label_sz)
                    .color(dark)
                    .draw();
            }
        }

        // 谱师 / 画师：从「原位置往左偏一点」的地方滑回原位，同时淡入
        let chart_dx = -0.035 * (1. - chart_p);
        if chart_dx != 0. {
            gl.push_model_matrix(Mat4::from_translation(vec3(chart_dx, 0., 0.)));
        }
        let t = ui.text("Chart")
            .pos(main.x + main.w / 6., main.y + main.h * 1.2)
            .anchor(0., 0.)
            .size(0.3)
            .color(fade(WHITE, chart_p))
            .draw();
        ui.text(&self.charter)
            .pos(t.x, t.y + top / 20.)
            .anchor(0., 0.)
            .size(0.47)
            .color(fade(WHITE, chart_p))
            .draw();
        if chart_dx != 0. {
            gl.pop_model_matrix();
        }
        let illu_dx = -0.035 * (1. - illu_p);
        if illu_dx != 0. {
            gl.push_model_matrix(Mat4::from_translation(vec3(illu_dx, 0., 0.)));
        }
        let w = 0.027;
        let t = ui.text("Illustration")
            .pos(t.x - w, t.y + w / 0.13 / 13. * 5.)
            .anchor(0., 0.)
            .size(0.3)
            .color(fade(WHITE, illu_p))
            .draw();
        ui.text(&self.info.illustrator)
            .pos(t.x, t.y + top / 20.)
            .anchor(0., 0.)
            .size(0.47)
            .color(fade(WHITE, illu_p))
            .draw();
        if illu_dx != 0. {
            gl.pop_model_matrix();
        }

        // HUD 自定义：提示文本（tip）。没有 tip 的谱面也登记槽位，方便统一排版。
        let tip_slot = crate::hud::slot_or(
            ui,
            "loading",
            "tip",
            crate::hud::Cap(true, true, true),
            Rect::new(-0.91, top * 0.92 - 0.5, 1.5, 0.5),
        );
        if let Some(tip) = &self.info.tip {
            let k = (tip_slot.h / 0.5).clamp(0.25, 4.);
            let tip_dx = 0.;
            if tip_dx != 0. {
                gl.push_model_matrix(Mat4::from_translation(vec3(tip_dx, 0., 0.)));
            }
            ui.text(tip)
                .pos(tip_slot.x, tip_slot.bottom())
                .anchor(0., 1.)
                .size(0.47 * k)
                .color(fade(WHITE, tip_p))
                .draw();
            if tip_dx != 0. {
                gl.pop_model_matrix();
            }
        }

        let load_text = "Loading...";
        let m = ui.text(load_text).size(0.44).measure();
        // HUD 自定义：加载进度文本（可移动；默认矩形基于原位置）。
        let load_slot = crate::hud::slot_or(ui, "loading", "loading", crate::hud::Cap(true, false, false), Rect::new(0.87 - m.w, top * 0.92 - 0.2, m.w, 0.2));
        // Loading 最后淡入，并带一点由小到大的弹性
        let load_k = 1.;
        let load_scaling = false;
        if load_scaling {
            let c = load_slot.center();
            gl.push_model_matrix(
                Mat4::from_translation(vec3(c.x, c.y, 0.))
                    * Mat4::from_scale(vec3(load_k, load_k, 1.))
                    * Mat4::from_translation(vec3(-c.x, -c.y, 0.)),
            );
        }
        let t = ui.text(load_text)
            .pos(load_slot.right(), load_slot.bottom())
            .anchor(1., 1.)
            .size(0.44)
            .color(fade(WHITE, load_p))
            .draw();
        let we = 0.2;
        let he = 0.5;
        let r = Rect::new(t.x - t.w * we, t.y - t.h * he, t.w * (1. + we * 2.), t.h * (1. + he * 2.));

        let p = 0.6;
        let s = 0.2;
        let t_val = ((now - 0.3).max(0.) % (p * 2. + s)) / p;
        let st = (t_val - 1.).clamp(0., 1.).powi(3);
        let en = 1. - (1. - t_val.min(1.)).powi(3);

        let mut progress_r = Rect::new(r.x + r.w * st, r.y, r.w * (en - st), r.h);
        ui.fill_rect(progress_r, fade(WHITE, load_p));
        progress_r.x += dx;
        ui.scissor(progress_r, |ui| {
            ui.text(load_text)
                .pos(load_slot.right(), load_slot.bottom())
                .anchor(1., 1.)
                .size(0.44)
                .color(fade(BLACK, load_p))
                .draw();
        });
        if load_scaling {
            gl.pop_model_matrix();
        }

        if panel_off != 0. {
            gl.pop_model_matrix();
        }
        if dx != 0. {
            gl.pop_model_matrix();
        }

        // 原来的整屏白闪已移除。转场的暗场由选曲页那边完成（按下游玩后 0.14s 压黑），
        // 加载页这里直接用自身的深色底 + 背景淡入接上去，就是 Phigros 那种「黑下去再亮起」的节奏。
        *crate::scene::LAUNCH_FLASH.lock().unwrap() = None;

        if crate::hud::edit_active() {
            crate::hud::editor_render(ui);
        }

        Ok(())
    }

    fn next_scene(&mut self, tm: &mut TimeManager) -> NextScene {
        if crate::hud::edit_active() {
            if let Some(scene) = self.next_scene.take() {
                return scene;
            }
        }
        if matches!(self.next_scene, Some(NextScene::PopWithResult(_))) {
            return self.next_scene.take().unwrap();
        }
        if tm.now() as f32 > self.finish_time + TRANSITION_TIME + WAIT_TIME {
            if let Some(scene) = self.next_scene.take() {
                return scene;
            }
        }
        NextScene::None
    }
}