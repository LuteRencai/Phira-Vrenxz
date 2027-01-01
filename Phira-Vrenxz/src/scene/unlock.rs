use anyhow::{bail, Context, Result};
use macroquad::prelude::*;
use prpr::{
    config::Config,
    core::{demux_audio, Anim, Keyframe, Video},
    ext::{create_audio_manger, semi_black, semi_white, SafeTexture, ScaleType},
    fs::FileSystem,
    info::ChartInfo,
    scene::{BasicPlayer, GameMode, LoadingScene, NextScene, SaveFn, Scene, UpdateFn, UploadFn},
    time::TimeManager,
    ui::LoadingParams,
};
use sasa::{AudioManager, Music, MusicParams};
use tracing::warn;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};

#[allow(unused)]
fn trace_log(msg: &str) {
    use std::fs::OpenOptions;
    use std::io::Write;
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(r"F:\RustProject\phirLie\unlock_trace.log")
    {
        let _ = writeln!(
            f,
            "{} {}",
            chrono::Utc::now().format("%H:%M:%S%.3f"),
            msg
        );
    }
}

#[derive(Debug)]
enum State {
    Before,
    Playing,
    Blanking,
    Loading,
    Transforming,
}

struct Bgm {
    audio_manager: AudioManager,
    music: Music,
}

pub struct UnlockScene {
    loading_scene: Option<Box<LoadingScene>>,
    game_scene: Option<Box<dyn Scene>>,
    next_scene: Option<NextScene>,

    render_target: Option<RenderTarget>,
    video: Option<Video>,
    bgm: Option<Bgm>,
    /// 后续待播放的视频字节（多段官方演出按顺序无缝接播）
    pending_videos: VecDeque<Vec<u8>>,
    config: Config,

    background: SafeTexture,

    state: State,
}

impl UnlockScene {
    fn open_clip(bytes: Vec<u8>, config: &Config) -> Result<(Video, Option<Bgm>)> {
        let video = Video::new(bytes, 0., ScaleType::Inside, Anim::new(vec![Keyframe::new(0., 1., 0)]), Anim::default())?;
        let clip = demux_audio(video.video_file().path().to_str().unwrap())?;
        let bgm = match clip {
            Some(clip) => {
                let mut audio_manager = create_audio_manger(config)?;
                let music = audio_manager.create_music(
                    clip,
                    MusicParams {
                        amplifier: prpr::config::volume_amp(config.volume_music),
                        ..Default::default()
                    },
                )?;
                Some(Bgm { audio_manager, music })
            }
            None => None,
        };
        Ok((video, bgm))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn new(
        mode: GameMode,
        info: ChartInfo,
        config: Config,
        mut fs: Box<dyn FileSystem>,
        player: Option<BasicPlayer>,
        upload_fn: Option<UploadFn>,
        update_fn: Option<UpdateFn>,
        save_fn: Option<SaveFn>,
    ) -> Result<UnlockScene> {
        let bytes = fs
            .load_file(&info.unlock_video.clone().unwrap_or_else(|| "unlock.mp4".to_owned()))
            .await?;
        Self::from_videos(mode, info, config, fs, player, upload_fn, update_fn, save_fn, vec![bytes]).await
    }

    /// 播放一组已经下载好的官方演出视频（按顺序播放，全部播完后进入加载页 / 游戏）
    #[allow(clippy::too_many_arguments)]
    pub async fn new_with_videos(
        mode: GameMode,
        info: ChartInfo,
        config: Config,
        fs: Box<dyn FileSystem>,
        player: Option<BasicPlayer>,
        upload_fn: Option<UploadFn>,
        update_fn: Option<UpdateFn>,
        save_fn: Option<SaveFn>,
        videos: Vec<Vec<u8>>,
    ) -> Result<UnlockScene> {
        Self::from_videos(mode, info, config, fs, player, upload_fn, update_fn, save_fn, videos).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn from_videos(
        mode: GameMode,
        info: ChartInfo,
        config: Config,
        mut fs: Box<dyn FileSystem>,
        player: Option<BasicPlayer>,
        upload_fn: Option<UploadFn>,
        update_fn: Option<UpdateFn>,
        save_fn: Option<SaveFn>,
        videos: Vec<Vec<u8>>,
    ) -> Result<UnlockScene> {
        if videos.is_empty() {
            bail!("UnlockScene requires at least one video");
        }
        let mut pending_videos: VecDeque<Vec<u8>> = videos.into();
        let first = pending_videos.pop_front().unwrap();
        let (video, bgm) = Self::open_clip(first, &config)?;
        let video_duration = video.duration;

        use prpr::ext::BLACK_TEXTURE;
        let background = match async {
            let image = image::load_from_memory(&fs.load_file(&info.illustration).await?)
                .context("Failed to decode image")?;
            let (w, h) = (image.width(), image.height());
            let size = w as usize * h as usize;
            let blurred_rgb = image.to_rgb8();

            let mut blurred = Vec::with_capacity(size * 4);
            for input in blurred_rgb.chunks_exact(3) {
                blurred.extend_from_slice(input);
                blurred.push(255);
            }
            let bg = Texture2D::from_image(&Image { width: w as _, height: h as _, bytes: blurred });
            Ok::<_, anyhow::Error>(SafeTexture::from(bg))
        }.await {
            Ok(bg) => bg,
            Err(err) => {
                warn!("Failed to load unlock background: {:?}", err);
                BLACK_TEXTURE.clone()
            }
        };
        let loading_config = config.clone();
        let loading_scene = Some(Box::new(LoadingScene::new(mode, info, loading_config, fs, player, None, upload_fn, update_fn, save_fn, None, None).await?));

        trace_log(&format!(
            "UnlockScene::new done bgm={} video_dur={} pending={}",
            bgm.is_some(),
            video_duration,
            pending_videos.len()
        ));

        Ok(UnlockScene {
            loading_scene,
            next_scene: None,
            game_scene: None,

            render_target: None,
            video: Some(video),
            bgm,
            pending_videos,
            config,

            background,

            state: State::Before,
        })
    }
}

impl Scene for UnlockScene {
    fn enter(&mut self, tm: &mut TimeManager, target: Option<RenderTarget>) -> Result<()> {
        self.render_target = target;
        tm.reset();
        Ok(())
    }

    fn pause(&mut self, tm: &mut TimeManager) -> Result<()> {
        tm.pause();
        if let Some(bgm) = &mut self.bgm {
            bgm.music.pause()?;
        }
        Ok(())
    }

    fn resume(&mut self, tm: &mut TimeManager) -> Result<()> {
        tm.resume();
        if let Some(bgm) = &mut self.bgm {
            bgm.music.play()?;
        }
        Ok(())
    }

    fn update(&mut self, tm: &mut TimeManager) -> Result<()> {
        if let Some(bgm) = &mut self.bgm {
            bgm.audio_manager.recover_if_needed()?;
        }

        if self.game_scene.is_none() {
            self.loading_scene.as_mut().unwrap().update(tm)?;
            let loading_next_scene = self.loading_scene.as_mut().unwrap().next_scene(tm);
            match loading_next_scene {
                NextScene::PopWithResult(_) => self.next_scene = Some(loading_next_scene),
                NextScene::Replace(game_scene) => self.game_scene = Some(game_scene),
                _ => (),
            }
        }

        let t = tm.now();
        static FRAME: AtomicU32 = AtomicU32::new(0);
        let f = FRAME.fetch_add(1, Ordering::Relaxed);
        if f % 60 == 0 {
            let pos = self.bgm.as_ref().map(|b| b.music.position()).unwrap_or(-1.0);
            trace_log(&format!(
                "update f={} state={:?} t={:.3} pos={:.3} game_scene={}",
                f,
                self.state,
                t,
                pos,
                self.game_scene.is_some()
            ));
        }
        match self.state {
            State::Before => {
                if t > 0.5 {
                    trace_log(&format!("state Before->Playing t={:.3}", t));
                    self.state = State::Playing;
                    tm.reset();
                    if let Some(bgm) = &mut self.bgm {
                        bgm.music.seek_to(0.)?;
                        bgm.music.play()?;
                    }
                }
            }
            State::Playing => {
                // 以视频时长为主判断结束；音频仅作伴奏，若其元数据异常（长度异常大/解析失败）
                // 不作为卡死条件，避免"游玩完后一直停在高 FPS 空转"的假死现象
                // 一到片尾立刻切下一段（留 0.08s 容差避免音频位置差一点点卡在片尾；
                // 旧版多等 0.5 秒会让多段解锁演出衔接显得拖沓）
                if t + 0.08 >= self.video.as_ref().map(|v| v.duration).unwrap_or(0.) {
                    if let Some(next) = self.pending_videos.pop_front() {
                        // 多段官方演出：当前段播完立刻接下一段
                        trace_log(&format!("playlist next clip pending={} t={:.3}", self.pending_videos.len(), t));
                        self.bgm = None;
                        self.video = None;
                        match Self::open_clip(next, &self.config) {
                            Ok((video, bgm)) => {
                                self.video = Some(video);
                                self.bgm = bgm;
                                tm.reset();
                                if let Some(bgm) = &mut self.bgm {
                                    bgm.music.seek_to(0.)?;
                                    bgm.music.play()?;
                                }
                            }
                            Err(err) => {
                                warn!("Failed to open next unlock video: {:?}", err);
                                self.state = State::Blanking;
                                tm.reset();
                            }
                        }
                        return Ok(());
                    }
                    trace_log(&format!(
                        "state Playing->Blanking t={:.3} dur={:.3}",
                        t,
                        self.video.as_ref().map(|v| v.duration).unwrap_or(0.)
                    ));
                    self.state = State::Blanking;
                    tm.reset();
                } else {
                    if let Some(bgm) = &mut self.bgm {
                        let pos = bgm.music.position();
                        tm.update(pos as _);
                        if f % 15 == 0 {
                            trace_log(&format!("playing f={} t={:.3} pos={:.3}", f, t, pos));
                        }
                    }
                    if let Some(video) = &mut self.video {
                        video.update(t)?;
                    }
                }
            }
            State::Blanking => {
                // 黑屏缓冲 1 秒，随后进入加载等待
                if t > 1. {
                    trace_log(&format!("state Blanking->Loading t={:.3}", t));
                    self.state = State::Loading;
                    tm.reset();
                }
            }
            State::Loading => {
                if t > 1. && self.game_scene.is_some() {
                    trace_log(&format!("state Loading->Transforming t={:.3}", t));
                    // 解锁音频不再需要，提前释放，避免与 GameScene 的音频设备冲突
                    self.bgm = None;
                    self.state = State::Transforming;
                    tm.reset();
                }
            }
            State::Transforming => {
                // 过渡动画从 t=0 重新计时，真正走完 Loading 淡出与背景渐入后再切换
                if t > 1. {
                    if self.game_scene.is_none() {
                        bail!("UnlockScene exited at State::Transforming without GameScene");
                    }
                    trace_log("Transforming: dropping loading_scene/bgm");
                    // 先释放所有资源，避免 drop 时阻塞主线程
                    self.loading_scene = None;
                    self.bgm = None;
                    trace_log("Transforming: dropping video");
                    self.video = None;
                    trace_log("Transforming: video dropped, setting next_scene");
                    self.next_scene = self.game_scene.take().map(NextScene::Replace);
                    trace_log("Transforming: next_scene set, exiting UnlockScene");
                }
            }
        }

        Ok(())
    }

    fn render(&mut self, tm: &mut TimeManager, ui: &mut prpr::ui::Ui) -> Result<()> {
        let mut cam = ui.camera();
        let asp = -cam.zoom.y;
        let t = tm.now();
        cam.render_target = self.render_target;
        set_camera(&cam);
        clear_background(BLACK);

        match self.state {
            State::Playing => {
                if t > 0.05 {
                    self.video.as_ref().unwrap().render(t, asp, WHITE);
                }
            }
            State::Loading => {
                let pad = 0.07;
                let top = 1. / asp;
                ui.loading(
                    1. - pad,
                    top - pad,
                    t as f32,
                    WHITE,
                    LoadingParams {
                        width: 0.01,
                        radius: 0.04,
                        ..Default::default()
                    },
                );
            }
            State::Transforming => {
                let top = 1. / asp;
                if t < 0.5 {
                    let pad = 0.07;
                    let alpha = if t < 0.5 { 1. - t as f32 / 0.5 } else { 0. };
                    ui.loading(
                        1. - pad,
                        top - pad,
                        t as f32,
                        semi_white(alpha),
                        LoadingParams {
                            width: 0.01,
                            radius: 0.04,
                            ..Default::default()
                        },
                    );
                } else {
                    let alpha = if t < 0.5 { t as f32 / 0.5 * 0.3 } else { 0.3 };
                    let r = ui.screen_rect();
                    ui.fill_rect(r, (*self.background, r));
                    ui.fill_rect(r, semi_black(alpha));
                }
            }
            _ => (),
        }

        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        self.next_scene.take().unwrap_or_default()
    }
}
// ===== Desultory Signals 交互式解锁过场 =====
// 官方流程：开场视频 → 难度选择视频播到片尾冻结等玩家按 EZ/HD/IN/AT →
// 播放所选难度的专属演出视频 → 回到谱面库以所选难度进入加载/游玩。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DsState {
    Intro,
    Select,
    Choose,
    Diff,
    Finished,
}

pub struct DsUnlockScene {
    render_target: Option<RenderTarget>,
    video: Option<Video>,
    bgm: Option<Bgm>,
    select_bytes: Option<Vec<u8>>,
    diff_bytes: [Option<Vec<u8>>; 4],
    config: Config,
    state: DsState,
    freeze_t: f64,
    chosen: Option<usize>,
    next_result: Option<usize>,
}

impl DsUnlockScene {
    pub fn new(config: Config, intro: Vec<u8>, select: Vec<u8>, diffs: [Vec<u8>; 4]) -> Result<Self> {
        let (video, bgm) = UnlockScene::open_clip(intro, &config)?;
        let mut diff_bytes: [Option<Vec<u8>>; 4] = [None, None, None, None];
        for (i, bytes) in diffs.into_iter().enumerate() {
            diff_bytes[i] = Some(bytes);
        }
        Ok(Self {
            render_target: None,
            video: Some(video),
            bgm,
            select_bytes: Some(select),
            diff_bytes,
            config,
            state: DsState::Intro,
            freeze_t: 0.,
            chosen: None,
            next_result: None,
        })
    }

    fn play_clip(&mut self, tm: &mut TimeManager, bytes: Vec<u8>) -> Result<()> {
        self.bgm = None;
        self.video = None;
        let (video, bgm) = UnlockScene::open_clip(bytes, &self.config)?;
        self.video = Some(video);
        self.bgm = bgm;
        tm.reset();
        if let Some(bgm) = &mut self.bgm {
            bgm.music.seek_to(0.)?;
            bgm.music.play()?;
        }
        Ok(())
    }

    /// 玩家在冻结的难度选择画面上点击的位置 → EZ/HD/IN/AT
    fn hit_difficulty(pos: macroquad::math::Vec2) -> Option<usize> {
        let asp = screen_width() / screen_height();
        let top = 1.0 / asp;
        // 难度选择视频是 1440x1080 (4:3)，ScaleType::Inside 居中铺满高度
        let vw = (2.0 * top) * (4.0 / 3.0);
        let left = -vw / 2.0;
        if pos.y.abs() > top * 0.32 {
            return None;
        }
        let u = (pos.x - left) / vw;
        let bounds = [0.16, 0.362, 0.504, 0.639, 0.84];
        for i in 0..4 {
            if u >= bounds[i] && u < bounds[i + 1] {
                return Some(i);
            }
        }
        None
    }
}

impl Scene for DsUnlockScene {
    fn enter(&mut self, tm: &mut TimeManager, target: Option<RenderTarget>) -> Result<()> {
        self.render_target = target;
        tm.reset();
        if let Some(bgm) = &mut self.bgm {
            bgm.music.seek_to(0.)?;
            bgm.music.play()?;
        }
        Ok(())
    }

    fn pause(&mut self, tm: &mut TimeManager) -> Result<()> {
        tm.pause();
        if let Some(bgm) = &mut self.bgm {
            bgm.music.pause()?;
        }
        Ok(())
    }

    fn resume(&mut self, tm: &mut TimeManager) -> Result<()> {
        tm.resume();
        if let Some(bgm) = &mut self.bgm {
            bgm.music.play()?;
        }
        Ok(())
    }

    fn touch(&mut self, tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        if self.state != DsState::Choose || touch.phase != TouchPhase::Started {
            return Ok(false);
        }
        let Some(idx) = Self::hit_difficulty(touch.position) else { return Ok(false); };
        let Some(bytes) = self.diff_bytes[idx].take() else { return Ok(true); };
        self.chosen = Some(idx);
        self.state = DsState::Diff;
        if let Err(err) = self.play_clip(tm, bytes) {
            warn!("Failed to play Desultory Signals difficulty video: {:?}", err);
            self.state = DsState::Finished;
            self.next_result = Some(idx);
        }
        Ok(true)
    }

    fn update(&mut self, tm: &mut TimeManager) -> Result<()> {
        if let Some(bgm) = &mut self.bgm {
            bgm.audio_manager.recover_if_needed()?;
        }
        let dur = self.video.as_ref().map(|v| v.duration).unwrap_or(0.);
        if self.state == DsState::Choose {
            if let Some(video) = &mut self.video {
                let _ = video.update(self.freeze_t);
            }
            return Ok(());
        }
        if self.state == DsState::Finished {
            return Ok(());
        }
        let mut t = tm.now();
        if let Some(bgm) = &self.bgm {
            let pos = bgm.music.position();
            tm.update(pos as _);
            t = tm.now();
        }
        if t + 0.08 >= dur {
            match self.state {
                DsState::Intro => {
                    if let Some(bytes) = self.select_bytes.take() {
                        self.state = DsState::Select;
                        self.play_clip(tm, bytes)?;
                    } else {
                        self.state = DsState::Choose;
                        self.freeze_t = (dur - 0.05).max(0.);
                        if let Some(video) = &mut self.video {
                            let _ = video.update(self.freeze_t);
                        }
                        self.bgm = None;
                    }
                }
                DsState::Select => {
                    // 播完难度选择揭示动画后冻结在最后一帧，等玩家自己按难度
                    self.freeze_t = (dur - 0.05).max(0.);
                    if let Some(video) = &mut self.video {
                        let _ = video.update(self.freeze_t);
                    }
                    self.bgm = None;
                    self.state = DsState::Choose;
                    trace_log("DsUnlockScene: frozen at difficulty select, waiting for player");
                }
                DsState::Diff => {
                    self.state = DsState::Finished;
                    self.next_result = self.chosen;
                    self.bgm = None;
                    trace_log(&format!("DsUnlockScene: difficulty video done chosen={:?}", self.chosen));
                }
                _ => {}
            }
        } else if let Some(video) = &mut self.video {
            video.update(t)?;
        }
        Ok(())
    }

    fn render(&mut self, tm: &mut TimeManager, ui: &mut prpr::ui::Ui) -> Result<()> {
        let mut cam = ui.camera();
        let asp = -cam.zoom.y;
        let t = tm.now();
        cam.render_target = self.render_target;
        set_camera(&cam);
        clear_background(BLACK);

        let draw_t = match self.state {
            DsState::Choose => self.freeze_t,
            DsState::Intro | DsState::Select | DsState::Diff => t,
            DsState::Finished => return Ok(()),
        };
        if let Some(video) = &self.video {
            if matches!(self.state, DsState::Intro | DsState::Select | DsState::Diff) && draw_t > 0.01 {
                video.render(draw_t, asp, WHITE);
            } else if self.state == DsState::Choose {
                video.render(draw_t, asp, WHITE);
            }
        }
        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        match self.next_result.take() {
            Some(idx) => NextScene::PopWithResult(Box::new(idx)),
            None => NextScene::None,
        }
    }
}
