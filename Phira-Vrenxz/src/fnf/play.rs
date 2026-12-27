//! FNF 4K 定轨游玩场景。
//!
//! 规则照 FNF 官方源码（`PlayState.hx` / `FlxNote.hx` / `Conductor.hx`）：
//! - 4 条固定轨道，左侧 4 轨是对手（Dad，自动演出），右侧 4 轨是玩家（BF，手动）
//! - 默认上滚（note 从下往上走到顶部判定区），像素/毫秒 = 0.45 × speed（1280×720 逻辑画布）
//! - 判定窗口 Sick ±45ms / Good ±90ms / Bad ±135ms / Shit ±166ms，超过 166ms 判 Miss
//! - 血条 0..2（初始 1），打中 +0.023，Miss -0.0475，归零 Game Over
//! - 玩家键位：方向键 或 WASD（左 下 上 右），也支持触屏点击玩家轨
//!
//! 资源全部从模组目录按需读取（找不到就逐项回退，缺贴图时用几何图形保底能玩）。

use super::{
    atlas::{load_texture, SparrowAtlas, Sprite},
    chart::{FnfChart, FnfNote, Side},
    mods::{AssetRoots, FnfModInfo, FnfSongEntry, SongAudio},
};
use anyhow::{anyhow, Result};
use macroquad::prelude::*;
use prpr::{
    ext::SafeTexture,
    scene::{NextScene, Scene},
    time::TimeManager,
    ui::{Ui, UI_AUDIO},
};
use sasa::{AudioClip, Frame, Music, MusicParams, PlaySfxParams, Sfx};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::Arc,
};

const W: f32 = 1280.;
const H: f32 = 720.;
/// FNF 顶部判定区 y（1280×720 逻辑画布）
const STRUM_Y: f32 = 62.;
/// 两侧 4K 轨道中心 x
const OPP_X: [f32; 4] = [124., 208., 292., 376.];
const PLAYER_X: [f32; 4] = [904., 988., 1072., 1156.];
/// 轨道间距
const LANE_COLS: [Color; 4] = [
    Color::new(0.76, 0.29, 0.60, 1.), // 紫 左
    Color::new(0.0, 0.93, 0.99, 1.),  // 青 下
    Color::new(0.07, 0.96, 0.03, 1.), // 绿 上
    Color::new(0.97, 0.22, 0.25, 1.), // 红 右
];
const LANE_NAMES: [&str; 4] = ["LEFT", "DOWN", "UP", "RIGHT"];
const LANE_COLORS: [&str; 4] = ["purple", "blue", "green", "red"];
const NOTE_SCALE: f32 = 0.64;

#[derive(Clone, Copy)]
struct Screen {
    sc: f32,
    ox: f32,
    oy: f32,
}

impl Screen {
    fn new(ui: &Ui) -> Self {
        let top = ui.top;
        let sc = (2.0 / W).min((2.0 * top) / H);
        Self {
            sc,
            ox: -W * sc * 0.5,
            oy: -H * sc * 0.5,
        }
    }
    fn p(&self, x: f32, y: f32) -> Vec2 {
        vec2(self.ox + x * self.sc, self.oy + y * self.sc)
    }
    fn r(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        let a = self.p(x, y);
        Rect::new(a.x, a.y, w * self.sc, h * self.sc)
    }
    fn inv(&self, x: f32, y: f32) -> Vec2 {
        vec2((x - self.ox) / self.sc, (y - self.oy) / self.sc)
    }
}

/// 一套音符皮肤（来自模组 `images/NOTE_assets.png/.xml` 或 noteSkins）
#[derive(Default)]
struct NoteSkin {
    arrows: [Option<Sprite>; 4],
    press: [Option<Sprite>; 4],
    confirm: [Option<Sprite>; 4],
    note: [Option<Sprite>; 4],
    hold_piece: [Option<Sprite>; 4],
    hold_end: [Option<Sprite>; 4],
    any: bool,
}

impl NoteSkin {
    fn load(assets: &AssetRoots) -> Self {
        let mut skin = Self::default();
        let candidates = [
            "NOTE_assets",
            "note_assets",
            "NOTE_Assets",
            "noteSkins/default/NOTE_assets",
            "noteSkins/note/NOTE_assets",
        ];
        let mut atlas: Option<Arc<SparrowAtlas>> = None;
        for name in candidates {
            if let Some((png, Some(xml))) = assets.find_sparrow(name) {
                if let Ok(a) = SparrowAtlas::load(&png, &xml) {
                    atlas = Some(Arc::new(a));
                    break;
                }
            }
        }
        if let Some(a) = atlas {
            let first = |names: &[String]| -> Option<Sprite> {
                for n in names {
                    if let Some(s) = Sprite::from_atlas(&a, n) {
                        return Some(s);
                    }
                }
                None
            };
            for i in 0..4 {
                let dir = LANE_NAMES[i];
                let col = LANE_COLORS[i];
                skin.arrows[i] = first(&[
                    format!("arrow{dir}"),
                    format!("arrow{}", dir.to_lowercase()),
                    format!("arrow {dir}"),
                    format!("{} arrow", col),
                    format!("NOTE_{dir}"),
                ]);
                skin.press[i] = first(&[
                    format!("{} press", dir.to_lowercase()),
                    format!("{dir} press"),
                    format!("arrow{dir} press"),
                    format!("{} press", col),
                ]);
                skin.confirm[i] = first(&[
                    format!("{} confirm", dir.to_lowercase()),
                    format!("{dir} confirm"),
                    format!("arrow{dir} confirm"),
                    format!("{} confirm", col),
                ]);
                skin.note[i] = first(&[
                    format!("{col}0000"),
                    format!("{col}0"),
                    format!("{col}"),
                    format!("note{}", dir.to_lowercase()),
                    format!("note {dir}"),
                    format!("{col} note"),
                ]);
                skin.hold_piece[i] = first(&[format!("{col} hold piece"), format!("{col} hold left piece"), format!("{col}0{}", 1)]);
                skin.hold_end[i] = first(&[format!("{col} hold end"), format!("{col} hold right end")]);
                skin.any = skin.any || skin.note[i].is_some() || skin.arrows[i].is_some();
            }
            if !skin.any {
                // 图集有 xml 但名字对不上：按颜色名在前 N 帧兜底
                for i in 0..4 {
                    let col = LANE_COLORS[i];
                    let _ = col;
                }
            }
        }
        skin
    }

    fn has(&self) -> bool {
        self.any
    }
}

#[derive(Clone)]
struct AnimDef {
    prefix: String,
    fps: f32,
    loop_: bool,
    off_x: f32,
    off_y: f32,
}

struct CharActor {
    atlas: Option<Arc<SparrowAtlas>>,
    png: Option<SafeTexture>,
    anims: HashMap<String, AnimDef>,
    frames: Vec<String>,
    cur: String,
    t: f32,
    pos: Vec2,
    scale: f32,
    flip_x: bool,
    visible: bool,
}

fn anim_prefixes_default(name: &str) -> HashMap<String, AnimDef> {
    let mut m = HashMap::new();
    let mut ins = |k: &str, prefix: &str, fps: f32, loop_: bool| {
        m.insert(
            k.to_string(),
            AnimDef {
                prefix: prefix.to_string(),
                fps,
                loop_,
                off_x: 0.,
                off_y: 0.,
            },
        );
    };
    match name {
        "bf" => {
            ins("idle", "BF idle dance", 24., true);
            ins("singLEFT", "BF NOTE LEFT", 24., false);
            ins("singDOWN", "BF NOTE DOWN", 24., false);
            ins("singUP", "BF NOTE UP", 24., false);
            ins("singRIGHT", "BF NOTE RIGHT", 24., false);
        }
        "dad" => {
            ins("idle", "Dad idle dance", 24., true);
            ins("singLEFT", "DAD NOTE LEFT", 24., false);
            ins("singDOWN", "DAD NOTE DOWN", 24., false);
            ins("singUP", "DAD NOTE UP", 24., false);
            ins("singRIGHT", "DAD NOTE RIGHT", 24., false);
        }
        "gf" => {
            ins("idle", "GF Dancing Beat", 24., true);
        }
        _ => {}
    }
    m
}

impl CharActor {
    fn none() -> Self {
        Self {
            atlas: None,
            png: None,
            anims: HashMap::new(),
            frames: Vec::new(),
            cur: "idle".into(),
            t: 0.,
            pos: Vec2::ZERO,
            scale: 1.,
            flip_x: false,
            visible: false,
        }
    }

    fn load(assets: &AssetRoots, name: &str, pos: Vec2, target_h: f32, flip_x: bool, flip_y: bool) -> Self {
        let _ = flip_y;
        let mut actor = Self::none();
        actor.pos = pos;
        actor.flip_x = flip_x;
        let name = if name.trim().is_empty() { "bf" } else { name.trim() };
        let mut image: Option<String> = None;
        let mut json_anims: Vec<(String, AnimDef)> = Vec::new();
        if let Some(jp) = assets.find_data_json("characters", name) {
            if let Ok(text) = fs::read_to_string(&jp) {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    if let Some(img) = v
                        .get("image")
                        .or_else(|| v.get("atlas"))
                        .or_else(|| v.get("images"))
                        .and_then(|it| it.as_str())
                    {
                        if !img.is_empty() {
                            image = Some(img.to_string());
                        }
                    }
                    if let Some(arr) = v.get("animations").and_then(|it| it.as_array()) {
                        for a in arr {
                            let anim = a.get("anim").and_then(|x| x.as_str()).unwrap_or("");
                            let prefix = a
                                .get("name")
                                .or_else(|| a.get("prefix"))
                                .and_then(|x| x.as_str())
                                .unwrap_or("");
                            if anim.is_empty() || prefix.is_empty() {
                                continue;
                            }
                            let fps = a.get("fps").and_then(|x| x.as_f64()).unwrap_or(24.) as f32;
                            let loop_ = a.get("loop").and_then(|x| x.as_bool()).unwrap_or(false);
                            let (mut ox, mut oy) = (0., 0.);
                            if let Some(off) = a.get("offsets").and_then(|x| x.as_array()) {
                                ox = off.first().and_then(|x| x.as_f64()).unwrap_or(0.) as f32;
                                oy = off.get(1).and_then(|x| x.as_f64()).unwrap_or(0.) as f32;
                            }
                            json_anims.push((
                                anim.to_string(),
                                AnimDef {
                                    prefix: prefix.to_string(),
                                    fps,
                                    loop_,
                                    off_x: ox,
                                    off_y: oy,
                                },
                            ));
                        }
                    }
                }
            }
        }
        let default_img = match name {
            "bf" => "BOYFRIEND",
            "dad" => "DADDY_DEAREST",
            "gf" => "GF_assets",
            other => other,
        };
        let image = image.unwrap_or_else(|| default_img.to_string());
        // 找图集：先带 xml 的 sparrow，再整张 png
        if let Some((png, Some(xml))) = assets.find_sparrow(&image) {
            if let Ok(a) = SparrowAtlas::load(&png, &xml) {
                actor.atlas = Some(Arc::new(a));
            }
        }
        if actor.atlas.is_none() {
            if let Some(p) = assets.find_image_any(&image) {
                actor.png = load_texture(&p).ok();
            }
        }
        let mut anims: HashMap<String, AnimDef> = anim_prefixes_default(name);
        for (k, v) in json_anims {
            anims.insert(k, v);
        }
        // 别名：idle_loop / danceLeft → idle
        if let Some(d) = anims.get("idle_loop").cloned() {
            anims.entry("idle".into()).or_insert(d);
        }
        actor.anims = anims;
        if actor.atlas.is_some() {
            actor.set_anim("idle");
            // 按 idle 帧高计算缩放（铺到 target_h）
            let (mut h, mut w) = (0f32, 0f32);
            if let Some(a) = &actor.atlas {
                if let Some(n) = actor.frames.first() {
                    if let Some(f) = a.frame(n) {
                        h = if f.frame_h > 0. { f.frame_h } else { f.h };
                        w = if f.frame_w > 0. { f.frame_w } else { f.w };
                    }
                }
            }
            let _ = w;
            actor.scale = if h > 1. { target_h / h } else { 1. };
            actor.visible = !actor.frames.is_empty();
        } else if let Some(t) = &actor.png {
            let h = t.height().max(1.);
            actor.scale = target_h / h;
            actor.visible = true;
        }
        actor
    }

    fn set_anim(&mut self, name: &str) {
        if self.cur == name && !self.frames.is_empty() {
            return;
        }
        let Some(a) = &self.atlas else { return };
        let def = self
            .anims
            .get(name)
            .or_else(|| if name == "idle" { self.anims.get("idle_loop") } else { None })
            .or_else(|| if name == "idle" { self.anims.values().next() } else { None });
        let Some(def) = def else { return };
        let mut frames = a.frames_with_prefix(&def.prefix);
        if frames.is_empty() {
            // 前缀后面常带 "0000"，有些图集写成 "BF NOTE LEFT0" 之类，只按单词边界再试
            frames = a.frames_with_prefix(def.prefix.trim());
        }
        if frames.is_empty() {
            return;
        }
        self.cur = name.to_string();
        self.frames = frames;
        self.t = 0.;
    }

    /// 返回当前帧 Sprite 与偏移
    fn tick(&mut self, dt: f32, allow_idle: bool) {
        let Some(def) = self.anims.get(&self.cur).cloned() else { return };
        self.t += dt;
        let n = self.frames.len().max(1);
        let last = ((self.t * def.fps) as usize).min(n - 1);
        if !def.loop_ && ((self.t * def.fps) as usize) >= n && allow_idle {
            self.set_anim("idle");
        }
    }

    fn draw(&self, ui: &mut Ui, scr: &Screen) {
        if !self.visible {
            return;
        }
        let c = scr.p(self.pos.x, self.pos.y);
        if let Some(a) = &self.atlas {
            if self.frames.is_empty() {
                return;
            }
            let def = self.anims.get(&self.cur);
            let fps = def.map(|d| d.fps).unwrap_or(24.);
            let loop_ = def.map(|d| d.loop_).unwrap_or(true);
            let n = self.frames.len();
            let mut idx = (self.t * fps) as usize;
            idx = if loop_ { idx % n } else { idx.min(n - 1) };
            let (ox, oy) = def.map(|d| (d.off_x, d.off_y)).unwrap_or((0., 0.));
            let center = vec2(c.x + ox * self.scale * scr.sc, c.y + oy * self.scale * scr.sc);
            let sp = Sprite::Atlas(Arc::clone(a), self.frames[idx].clone());
            sp.draw(ui, center, self.scale * scr.sc, 0., self.flip_x, WHITE);
        } else if let Some(t) = &self.png {
            Sprite::Png(t.clone()).draw(ui, c, self.scale * scr.sc, 0., self.flip_x, WHITE);
        }
    }
}

struct BgLayer {
    sprite: Sprite,
    pos: Vec2,
    scale: f32,
    alpha: f32,
    flip_x: bool,
}

fn load_sprite_static(assets: &AssetRoots, name: &str) -> Option<Sprite> {
    let mut name = name.trim();
    if let Some(x) = name.strip_prefix("images/") {
        name = x;
    }
    let stem = name.strip_suffix(".png").or_else(|| name.strip_suffix(".PNG")).unwrap_or(name);
    if let Some((png, Some(xml))) = assets.find_sparrow(stem) {
        if let Ok(a) = SparrowAtlas::load(&png, &xml) {
            let a = Arc::new(a);
            let first = a.sorted.first().cloned()?;
            return Some(Sprite::Atlas(a, first));
        }
    }
    let p = assets.find_image_any(stem)?;
    load_texture(&p).ok().map(Sprite::Png)
}

impl BgLayer {
    fn draw(&self, ui: &mut Ui, scr: &Screen) {
        let c = scr.p(self.pos.x, self.pos.y);
        self.sprite
            .draw(ui, c, self.scale * scr.sc, 0., self.flip_x, Color::new(1., 1., 1., self.alpha.clamp(0., 1.)));
    }
}

fn load_stage(assets: &AssetRoots, stage: &str) -> Vec<BgLayer> {
    let mut layers: Vec<BgLayer> = Vec::new();
    // 1) 新版 FNF stage json：props: [{ assetPath, position, scale, alpha, zIndex, flipX }]
    if let Some(jp) = assets.find_data_json("stages", stage) {
        if let Ok(text) = fs::read_to_string(&jp) {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                let dir = v.get("directory").and_then(|x| x.as_str()).unwrap_or("");
                if let Some(props) = v.get("props").and_then(|x| x.as_array()) {
                    let mut tmp: Vec<(i64, BgLayer)> = Vec::new();
                    for p in props {
                        let Some(asset) = p.get("assetPath").and_then(|x| x.as_str()) else { continue };
                        if asset.starts_with('#') {
                            continue;
                        }
                        let mut sprite = None;
                        for cand in [asset, &format!("images/{asset}"), &format!("{dir}/{asset}"), &format!("images/{dir}/{asset}")] {
                            if let Some(s) = load_sprite_static(assets, cand) {
                                sprite = Some(s);
                                break;
                            }
                        }
                        let Some(sprite) = sprite else { continue };
                        let pos = p.get("position").and_then(|x| x.as_array()).map(|a| {
                            vec2(
                                a.first().and_then(|x| x.as_f64()).unwrap_or(0.) as f32,
                                a.get(1).and_then(|x| x.as_f64()).unwrap_or(0.) as f32,
                            )
                        });
                        let center = pos.map(|p| vec2(p.x + (W - 1280.) * 0.5, p.y + 0.)).unwrap_or(vec2(W * 0.5, H * 0.5));
                        // 舞台坐标系和 1280×720 对齐（y 向下），直接作为中心点
                        let pos = vec2(center.x, center.y);
                        let scale = match p.get("scale") {
                            Some(Value::Array(a)) => a.first().and_then(|x| x.as_f64()).unwrap_or(1.) as f32,
                            Some(x) => x.as_f64().unwrap_or(1.) as f32,
                            None => 1.,
                        };
                        let alpha = p.get("alpha").and_then(|x| x.as_f64()).unwrap_or(1.) as f32;
                        let flip_x = p.get("flipX").and_then(|x| x.as_bool()).unwrap_or(false);
                        let z = p.get("zIndex").and_then(|x| x.as_i64()).unwrap_or(0);
                        tmp.push((
                            z,
                            BgLayer {
                                sprite,
                                pos,
                                scale,
                                alpha,
                                flip_x,
                            },
                        ));
                    }
                    tmp.sort_by_key(|(z, _)| *z);
                    layers = tmp.into_iter().map(|(_, l)| l).collect();
                }
            }
        }
    }
    if layers.is_empty() {
        // 2) 常见整图兜底：<stage>.png / bg.png / background.png / stageback.png
        let cands = [stage.to_string(), "bg".into(), "background".into(), "stageback".into(), "stageBG".into()];
        for c in cands {
            if let Some(sprite) = load_sprite_static(assets, &c) {
                let (sw, sh) = sprite.size();
                let scale = (W / sw.max(1.)).max(H / sh.max(1.)).max(1.0);
                layers.push(BgLayer {
                    sprite,
                    pos: vec2(W * 0.5, H * 0.5),
                    scale,
                    alpha: 1.,
                    flip_x: false,
                });
                break;
            }
        }
    }
    layers
}

/// 把 Inst + Voices 解码并混成一条音轨（FNF 里两轨同时播放、同起点）。
fn load_mixed_clip(audio: &SongAudio) -> Result<Option<AudioClip>> {
    fn decode(p: &Path) -> Result<(Vec<Frame>, u32)> {
        let bytes = fs::read(p).map_err(|e| anyhow!("读取音频失败 {}: {e}", p.display()))?;
        let (frames, rate) = AudioClip::decode(bytes).map_err(|e| anyhow!("解码音频失败 {}: {e:?}", p.display()))?;
        Ok((frames, rate))
    }
    let inst = match &audio.inst {
        Some(p) => Some(decode(p)?),
        None => None,
    };
    let voices = match &audio.voices {
        Some(p) => decode(p).ok(),
        None => None,
    };
    match (inst, voices) {
        (None, None) => Ok(None),
        (Some((frames, rate)), None) => Ok(Some(AudioClip::from_raw(frames, rate))),
        (None, Some((frames, rate))) => Ok(Some(AudioClip::from_raw(frames, rate))),
        (Some((mut a, rate)), Some((b, brate))) => {
            if brate == rate {
                if b.len() > a.len() {
                    a.resize(b.len(), Frame(0., 0.));
                }
                for (i, f) in b.iter().enumerate() {
                    a[i].0 += f.0;
                    a[i].1 += f.1;
                }
            } else {
                // 采样率不同：把 b 最近邻重采样到 rate
                let ratio = rate as f64 / brate as f64;
                let new_len = ((b.len() as f64) * ratio).ceil() as usize;
                if new_len > a.len() {
                    a.resize(new_len, Frame(0., 0.));
                }
                for i in 0..new_len {
                    let j = ((i as f64) / ratio).floor() as usize;
                    if j < b.len() {
                        a[i].0 += b[j].0;
                        a[i].1 += b[j].1;
                    }
                }
            }
            Ok(Some(AudioClip::from_raw(a, rate)))
        }
    }
}

fn load_sfx_at(assets: &AssetRoots, names: &[&str]) -> Option<Sfx> {
    for n in names {
        if let Some(p) = assets.find_sound(n) {
            if let Ok(bytes) = fs::read(&p) {
                if let Ok((frames, rate)) = AudioClip::decode(bytes) {
                    let clip = AudioClip::from_raw(frames, rate);
                    let sfx = UI_AUDIO.with(|it| it.borrow_mut().create_sfx(clip, None).ok());
                    return sfx;
                }
            }
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PlayState {
    Countdown,
    Playing,
    GameOver,
    Result,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NState {
    Pending,
    Hold,
    Done,
    Missed,
}

#[derive(Clone)]
struct RNote {
    time: f32,
    hold: f32,
    lane: u8,
    state: NState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Judge {
    Sick,
    Good,
    Bad,
    Shit,
}

impl Judge {
    fn label(self) -> &'static str {
        match self {
            Judge::Sick => "Sick!!",
            Judge::Good => "Good",
            Judge::Bad => "Bad",
            Judge::Shit => "Shit",
        }
    }
    fn color(self) -> Color {
        match self {
            Judge::Sick => Color::new(0.19, 0.94, 0.68, 1.),
            Judge::Good => Color::new(0.21, 0.73, 0.96, 1.),
            Judge::Bad => Color::new(0.97, 0.62, 0.16, 1.),
            Judge::Shit => Color::new(0.74, 0.27, 0.24, 1.),
        }
    }
    fn score(self) -> i32 {
        match self {
            Judge::Sick => 350,
            Judge::Good => 200,
            Judge::Bad => 100,
            Judge::Shit => 50,
        }
    }
    fn acc(self) -> f64 {
        match self {
            Judge::Sick => 1.0,
            Judge::Good => 0.67,
            Judge::Bad => 0.34,
            Judge::Shit => 0.0,
        }
    }
}

pub struct FnfPlayScene {
    chart: FnfChart,
    assets: AssetRoots,
    skin: NoteSkin,
    bg: Vec<BgLayer>,
    gf: CharActor,
    dad: CharActor,
    bf: CharActor,
    healthbar: Option<Sprite>,
    icon_dad: Option<Sprite>,
    icon_bf: Option<Sprite>,
    music: Option<Music>,
    sfx_count: [Option<Sfx>; 3],
    sfx_go: Option<Sfx>,
    sfx_miss: Option<Sfx>,
    sfx_death: Option<Sfx>,

    state: PlayState,
    /// 倒计时结束（音乐应开始）的时间点（tm.now 秒）
    song_start: f64,
    countdown_announced: i32,
    go_flash: f32,
    latency_ms: f32,
    last_pos_ms: f32,

    opp_notes: Vec<RNote>,
    player_notes: Vec<RNote>,
    lane_down: [bool; 4],
    lane_flash: [f32; 4],
    lane_confirm: [f32; 4],
    touch_lanes: HashMap<u64, u8>,
    queued_down: Vec<u8>,
    queued_up: Vec<u8>,

    health: f32,
    score: i32,
    combo: i32,
    max_combo: i32,
    misses: i32,
    judge_counts: [i32; 4],
    judge_popup: Option<(Judge, f32)>,
    combo_pop: f32,

    dad_sing: f32,
    bf_sing: f32,
    screen: Screen,
    next: NextScene,
    /// 帧间隔（给角色动画用）
    last_t: f64,
}

impl FnfPlayScene {
    pub fn new(mod_info: &FnfModInfo, entry: &FnfSongEntry, difficulty: &str, chart: FnfChart, audio: &SongAudio) -> Result<Self> {
        let assets = mod_info.assets();
        let _ = entry;
        let skin = NoteSkin::load(&assets);
        let bg = load_stage(&assets, &chart.stage);
        let gf = CharActor::load(&assets, &chart.gf, vec2(432., 392.), 300., false, false);
        let dad = CharActor::load(&assets, &chart.player2, vec2(262., 388.), 360., false, false);
        let bf = CharActor::load(&assets, &chart.player1, vec2(902., 400.), 370., true, false);

        let healthbar = ["healthBar", "healthbar", "healthBar.png"]
            .iter()
            .find_map(|n| {
                let n = n.trim_end_matches(".png");
                assets.find_image_any(n).and_then(|p| load_texture(&p).ok()).map(Sprite::Png)
            });
        let mut icon_dad = None;
        let mut icon_bf = None;
        for cand in [format!("icon-{}", chart.player2), format!("icons/icon-{}", chart.player2), "icon-dad".into(), "icons/icon-dad".into()] {
            if let Some(s) = load_sprite_static(&assets, &cand) {
                icon_dad = Some(s);
                break;
            }
        }
        for cand in [format!("icon-{}", chart.player1), format!("icons/icon-{}", chart.player1), "icon-bf".into(), "icons/icon-bf".into()] {
            if let Some(s) = load_sprite_static(&assets, &cand) {
                icon_bf = Some(s);
                break;
            }
        }

        let music = match load_mixed_clip(audio)? {
            Some(clip) => UI_AUDIO.with(|it| it.borrow_mut().create_music(clip, MusicParams::default()).ok()),
            None => None,
        };
        let sfx_count = [
            load_sfx_at(&assets, &["countdown/3", "3", "count3", "countdown_3", "three"]),
            load_sfx_at(&assets, &["countdown/2", "2", "count2", "countdown_2", "two"]),
            load_sfx_at(&assets, &["countdown/1", "1", "count1", "countdown_1", "one"]),
        ];
        let sfx_go = load_sfx_at(&assets, &["countdown/go", "go", "go!", "countgo"]);
        let sfx_miss = load_sfx_at(&assets, &["miss", "fnf_loss_sfx", "miss_sound", "missnote"]);
        let sfx_death = load_sfx_at(&assets, &["death", "gameOver", "gameover", "game_over"]);

        let opp_notes = chart
            .notes
            .iter()
            .filter(|n| n.side == Side::Opponent)
            .map(|n| RNote {
                time: n.time,
                hold: n.hold,
                lane: n.lane.min(3),
                state: NState::Pending,
            })
            .collect();
        let player_notes = chart
            .notes
            .iter()
            .filter(|n| n.side == Side::Player)
            .map(|n| RNote {
                time: n.time,
                hold: n.hold,
                lane: n.lane.min(3),
                state: NState::Pending,
            })
            .collect();

        let mut s = Self {
            chart,
            assets,
            skin,
            bg,
            gf,
            dad,
            bf,
            healthbar,
            icon_dad,
            icon_bf,
            music,
            sfx_count,
            sfx_go,
            sfx_miss,
            sfx_death,
            state: PlayState::Countdown,
            song_start: 0.,
            countdown_announced: -1,
            go_flash: 0.,
            latency_ms: 0.,
            last_pos_ms: 0.,
            opp_notes,
            player_notes,
            lane_down: [false; 4],
            lane_flash: [0.; 4],
            lane_confirm: [0.; 4],
            touch_lanes: HashMap::new(),
            queued_down: Vec::new(),
            queued_up: Vec::new(),
            health: 1.,
            score: 0,
            combo: 0,
            max_combo: 0,
            misses: 0,
            judge_counts: [0; 4],
            judge_popup: None,
            combo_pop: 0.,
            dad_sing: 0.,
            bf_sing: 0.,
            screen: Screen {
                sc: 1.,
                ox: -1.,
                oy: -0.5,
            },
            next: NextScene::None,
            last_t: 0.,
        };
        Ok(s)
    }

    fn reset(&mut self, now: f64) {
        for n in self.opp_notes.iter_mut().chain(self.player_notes.iter_mut()) {
            n.state = NState::Pending;
        }
        self.health = 1.;
        self.score = 0;
        self.combo = 0;
        self.max_combo = 0;
        self.misses = 0;
        self.judge_counts = [0; 4];
        self.judge_popup = None;
        self.lane_down = [false; 4];
        self.lane_flash = [0.; 4];
        self.lane_confirm = [0.; 4];
        self.queued_down.clear();
        self.queued_up.clear();
        self.dad_sing = 0.;
        self.bf_sing = 0.;
        self.go_flash = 0.;
        self.last_pos_ms = 0.;
        self.countdown_announced = -1;
        self.state = PlayState::Countdown;
        self.song_start = now + 3.0;
        if let Some(m) = &mut self.music {
            m.seek_to(0.0);
            m.pause();
        }
        self.dad.set_anim("idle");
        self.bf.set_anim("idle");
    }

    fn accuracy(&self) -> f64 {
        let total: i32 = self.judge_counts.iter().sum::<i32>() + self.misses;
        if total == 0 {
            return 1.0;
        }
        let num: f64 = self.judge_counts[0] as f64 * 1.0
            + self.judge_counts[1] as f64 * 0.67
            + self.judge_counts[2] as f64 * 0.34
            + self.judge_counts[3] as f64 * 0.0;
        num / total as f64
    }

    fn song_pos_ms(&self, tm: &TimeManager) -> f32 {
        let now = tm.now();
        if now < self.song_start {
            return -((self.song_start - now) * 1000.) as f32;
        }
        if let Some(m) = &self.music {
            (m.position() * 1000.) as f32 - self.latency_ms
        } else {
            ((now - self.song_start) * 1000.) as f32
        }
    }

    fn register_miss(&mut self) {
        self.misses += 1;
        self.combo = 0;
        self.health -= 0.0475;
        if let Some(sfx) = &mut self.sfx_miss {
            let _ = sfx.play(PlaySfxParams { amplifier: 0.9 });
        }
    }

    fn lane_press(&mut self, lane: u8) {
        let lane = lane as usize;
        if lane >= 4 || self.lane_down[lane] {
            return;
        }
        self.lane_down[lane] = true;
        self.lane_flash[lane] = 1.0;
        let pos = self.last_pos_ms;
        // 找该轨道里还没判的、离判定点最近的音符
        let mut best: Option<(usize, f32)> = None;
        for (i, n) in self.player_notes.iter().enumerate() {
            if n.lane as usize != lane || n.state != NState::Pending {
                continue;
            }
            let d = pos - n.time;
            if d.abs() <= 166. {
                if best.map(|(_, bd)| d.abs() < bd.abs()).unwrap_or(true) {
                    best = Some((i, d));
                }
            }
        }
        let Some((i, d)) = best else { return };
        let ad = d.abs();
        let judge = if ad <= 45. {
            Judge::Sick
        } else if ad <= 90. {
            Judge::Good
        } else if ad <= 135. {
            Judge::Bad
        } else {
            Judge::Shit
        };
        let hold = self.player_notes[i].hold;
        self.player_notes[i].state = if hold > 0. { NState::Hold } else { NState::Done };
        self.score += judge.score();
        self.combo += 1;
        self.max_combo = self.max_combo.max(self.combo);
        self.combo_pop = 1.0;
        self.health = (self.health + 0.023).min(2.0);
        self.judge_counts[judge as usize] += 1;
        self.judge_popup = Some((judge, 0.6));
        self.lane_confirm[lane] = 1.0;
        self.bf_sing = 0.45;
        self.bf.set_anim(&format!("sing{}", LANE_NAMES[lane]));
    }

    fn lane_release(&mut self, lane: u8) {
        let lane = lane as usize;
        if lane >= 4 {
            return;
        }
        self.lane_down[lane] = false;
        // 提前松手：正在 Hold 的长条断掉
        let mut dropped = 0;
        for n in self.player_notes.iter_mut() {
            if n.lane as usize == lane && n.state == NState::Hold {
                n.state = NState::Missed;
                dropped += 1;
            }
        }
        for _ in 0..dropped {
            self.register_miss();
        }
    }

    fn opp_hit(&mut self, lane: u8) {
        self.dad_sing = 0.45;
        self.dad.set_anim(&format!("sing{}", LANE_NAMES[lane as usize % 4]));
        self.health = (self.health + 0.023).min(2.0);
    }
}

impl Scene for FnfPlayScene {
    fn enter(&mut self, tm: &mut TimeManager, _target: Option<RenderTarget>) -> Result<()> {
        self.reset(tm.now());
        self.last_t = tm.now();
        Ok(())
    }

    fn update(&mut self, tm: &mut TimeManager) -> Result<()> {
        let now = tm.now();
        let dt = if self.last_t == 0. { 0.016 } else { ((now - self.last_t) as f32).clamp(0., 0.1) };
        self.last_t = now;
        self.go_flash = (self.go_flash - dt).max(0.0);
        for i in 0..4 {
            self.lane_flash[i] = (self.lane_flash[i] - dt * 5.0).max(0.0);
            self.lane_confirm[i] = (self.lane_confirm[i] - dt * 4.0).max(0.0);
        }
        self.combo_pop = (self.combo_pop - dt * 4.0).max(0.0);
        if let Some((_, t)) = &mut self.judge_popup {
            *t -= dt;
            if *t <= 0. {
                self.judge_popup = None;
            }
        }

        // 键盘：方向键 / WASD
        const KEYS: [[KeyCode; 2]; 4] = [
            [KeyCode::A, KeyCode::Left],
            [KeyCode::S, KeyCode::Down],
            [KeyCode::W, KeyCode::Up],
            [KeyCode::D, KeyCode::Right],
        ];
        if now < 0.05 {
            // 场景刚创建立即 reset（用真实 now）
        }
        // 首次 update 时把 song_start 对齐到当前时间轴
        if self.song_start == 0.0 {
            self.song_start = now + 3.0;
        }

        match self.state {
            PlayState::Countdown => {
                // 每秒响一声 3 / 2 / 1
                let remain = self.song_start - now;
                let tick = if remain > 2.0 { 0 } else if remain > 1.0 { 1 } else if remain > 0.0 { 2 } else { 3 };
                if tick > self.countdown_announced {
                    self.countdown_announced = tick;
                    if tick < 3 {
                        if let Some(s) = &mut self.sfx_count[tick as usize] {
                            let _ = s.play(PlaySfxParams { amplifier: 0.9 });
                        }
                    }
                }
                if now >= self.song_start {
                    self.state = PlayState::Playing;
                    self.go_flash = 0.9;
                    if let Some(s) = &mut self.sfx_go {
                        let _ = s.play(PlaySfxParams { amplifier: 0.9 });
                    }
                    if let Some(m) = &mut self.music {
                        m.play();
                    }
                }
                self.dad.tick(dt, true);
                self.bf.tick(dt, true);
                self.last_pos_ms = self.song_pos_ms(tm);
                return Ok(());
            }
            PlayState::GameOver | PlayState::Result => {
                if is_key_pressed(KeyCode::Escape) {
                    self.next = NextScene::Pop;
                } else if is_key_pressed(KeyCode::R) || is_key_pressed(KeyCode::Enter) {
                    self.reset(now);
                }
                self.dad.tick(dt, true);
                self.bf.tick(dt, true);
                return Ok(());
            }
            PlayState::Playing => {}
        }

        // ---- Playing ----
        let pos = self.song_pos_ms(tm);
        self.last_pos_ms = pos;

        // 键按下 / 松开（由 update 统一消费，触屏事件在 touch 里塞进队列）
        for lane in 0..4u8 {
            let pressed = KEYS[lane as usize].iter().any(|k| is_key_pressed(*k)) || self.queued_down.contains(&lane);
            let released = KEYS[lane as usize].iter().any(|k| is_key_released(*k)) || self.queued_up.contains(&lane);
            if pressed {
                self.lane_press(lane);
            }
            if released {
                self.lane_release(lane);
            }
        }
        self.queued_down.clear();
        self.queued_up.clear();

        // 对手自动打
        for i in 0..self.opp_notes.len() {
            if self.opp_notes[i].state == NState::Pending && self.opp_notes[i].time <= pos {
                self.opp_notes[i].state = NState::Done;
                let lane = self.opp_notes[i].lane;
                self.opp_hit(lane);
            }
        }
        // 玩家：长条打完 / 超时 Miss
        let mut miss_now = 0;
        for n in self.player_notes.iter_mut() {
            match n.state {
                NState::Hold if pos >= n.time + n.hold => n.state = NState::Done,
                NState::Pending if pos - n.time > 166. => {
                    n.state = NState::Missed;
                    miss_now += 1;
                }
                _ => {}
            }
        }
        for _ in 0..miss_now {
            self.register_miss();
        }

        // 角色动画
        if self.dad_sing > 0. {
            self.dad_sing -= dt;
            if self.dad_sing <= 0. {
                self.dad.set_anim("idle");
            }
        }
        if self.bf_sing > 0. {
            self.bf_sing -= dt;
            if self.bf_sing <= 0. {
                self.bf.set_anim("idle");
            }
        }
        self.dad.tick(dt, self.dad_sing <= 0.);
        self.bf.tick(dt, self.bf_sing <= 0.);
        self.gf.tick(dt, true);

        // 血条归零 → Game Over
        if self.health <= 0. {
            self.health = 0.;
            self.state = PlayState::GameOver;
            if let Some(m) = &mut self.music {
                m.pause();
            }
            if let Some(s) = &mut self.sfx_death {
                let _ = s.play(PlaySfxParams { amplifier: 0.9 });
            }
            return Ok(());
        }

        // 结束：音乐放完或超时（所有音符已过 + 尾巴 1.5s）
        let tail = self.chart.end_time + 1500.;
        if pos > tail && !self.player_notes.iter().any(|n| matches!(n.state, NState::Pending | NState::Hold)) {
            self.state = PlayState::Result;
            if let Some(m) = &mut self.music {
                m.pause();
            }
            if is_key_pressed(KeyCode::Escape) {
                self.next = NextScene::Pop;
            }
        }

        if is_key_pressed(KeyCode::Escape) {
            self.next = NextScene::Pop;
        }
        Ok(())
    }

    fn touch(&mut self, _tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        let p = self.screen.inv(touch.position.x, touch.position.y);
        match touch.phase {
            TouchPhase::Started => {
                if p.x > 820. && p.x < 1240. && p.y > 0. && p.y < H {
                    let mut best = 0u8;
                    let mut bd = f32::MAX;
                    for (i, x) in PLAYER_X.iter().enumerate() {
                        let d = (p.x - x).abs();
                        if d < bd {
                            bd = d;
                            best = i as u8;
                        }
                    }
                    if bd <= 70. {
                        self.touch_lanes.insert(touch.id, best);
                        self.queued_down.push(best);
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if let Some(lane) = self.touch_lanes.remove(&touch.id) {
                    self.queued_up.push(lane);
                    return Ok(true);
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    fn render(&mut self, tm: &mut TimeManager, ui: &mut Ui) -> Result<()> {
        let scr = Screen::new(ui);
        self.screen = scr;
        let pos = if self.state == PlayState::Playing { self.song_pos_ms(tm) } else { self.last_pos_ms };

        // 背景
        if self.bg.is_empty() {
            ui.fill_rect(ui.screen_rect(), Color::new(0.07, 0.06, 0.12, 1.));
            // 装饰：上下暗带
            ui.fill_rect(scr.r(0., 0., W, H), Color::new(0.05, 0.05, 0.1, 0.35));
        } else {
            ui.fill_rect(ui.screen_rect(), Color::new(0.02, 0.02, 0.04, 1.));
            for l in &self.bg {
                l.draw(ui, &scr);
            }
        }

        // 角色：gf → opponent → player
        self.gf.draw(ui, &scr);
        self.dad.draw(ui, &scr);
        self.bf.draw(ui, &scr);

        // 判定线 / 音符
        let spd = 0.45 * self.chart.speed.max(0.1);
        // 轨道暗底（便于辨认 4K 轨）
        for lane in 0..4 {
            for (side, xs) in [(0, &OPP_X), (1, &PLAYER_X)] {
                let x = xs[lane] - 34.;
                let c = if side == 1 { Color::new(LANE_COLS[lane].r, LANE_COLS[lane].g, LANE_COLS[lane].b, 0.10) } else { Color::new(0.6, 0.6, 0.8, 0.06) };
                ui.fill_rect(scr.r(x, 0., 68., H), c);
            }
        }

        // 对手音符（不经过玩家判定）
        for n in &self.opp_notes {
            if n.state != NState::Pending && n.state != NState::Done && n.state != NState::Hold {
                continue;
            }
            // 已经被对手打掉的，如果 hold 还在继续，也只画剩余长条
            self.draw_note(ui, &scr, n, OPP_X[n.lane as usize], pos, spd, true);
            if n.hold > 0. && n.state != NState::Pending {
                // 长条头已经打掉：仍然画剩余（draw_note 内部会裁剪到自身位置以下）
            }
        }
        // 玩家音符
        for n in &self.player_notes {
            self.draw_note(ui, &scr, n, PLAYER_X[n.lane as usize], pos, spd, false);
        }

        // 判定区箭头（对手 / 玩家）
        for lane in 0..4 {
            for (side, xs) in [(0, &OPP_X), (1, &PLAYER_X)] {
                let x = xs[lane];
                let pressed = side == 1 && self.lane_down[lane];
                let confirm = side == 1 && self.lane_confirm[lane] > 0.;
                let mut color = if side == 0 { Color::new(1., 1., 1., 0.85) } else { WHITE };
                if pressed {
                    color = Color::new(0.85, 0.85, 0.85, 1.);
                }
                if confirm {
                    color = Color::new(0.8, 0.9, 1., 1.);
                }
                let center = scr.p(x, STRUM_Y);
                let sp = if pressed {
                    self.skin.press[lane].clone().or_else(|| self.skin.arrows[lane].clone())
                } else if confirm {
                    self.skin.confirm[lane].clone().or_else(|| self.skin.arrows[lane].clone())
                } else {
                    self.skin.arrows[lane].clone()
                };
                let pulse = if side == 1 && pressed { 1.08 } else { 1.0 };
                match sp {
                    Some(sp) => sp.draw(ui, center, NOTE_SCALE * pulse * scr.sc, 0., false, color),
                    None => draw_arrow_fallback(ui, &scr, x, STRUM_Y, LANE_COLS[lane], pressed, 0.8),
                }
            }
        }

        // 血条
        let bar_w = 560.;
        let bar_x = (W - bar_w) * 0.5;
        let bar_y = 26.;
        let ratio = (self.health / 2.0).clamp(0., 1.);
        ui.fill_rect(scr.r(bar_x - 4., bar_y - 4., bar_w + 8., 24.), semi_black(0.75));
        if let Some(hb) = &self.healthbar {
            hb.draw(ui, scr.p(W * 0.5, bar_y + 8.), (bar_w / hb.size().0.max(1.)) * scr.sc, 0., false, WHITE);
        }
        // 对手色占左、玩家色占右
        let left_w = bar_w * (1.0 - ratio);
        if left_w > 0. {
            ui.fill_rect(scr.r(bar_x, bar_y, left_w, 16.), Color::new(0.72, 0.16, 0.22, 0.92));
        }
        let right_w = bar_w * ratio;
        if right_w > 0. {
            ui.fill_rect(scr.r(bar_x + left_w, bar_y, right_w, 16.), Color::new(0.2, 0.78, 0.42, 0.92));
        }
        // 血条图标
        let dad_icon = self.icon_dad.as_ref();
        let bf_icon = self.icon_bf.as_ref();
        if let Some(ic) = dad_icon {
            let (w, h) = ic.size();
            let s = 70. / h.max(1.);
            // 领先时自己的图标贴在分界处
            let x = if ratio <= 0.5 { bar_x + left_w + 8. + w * s * 0.5 } else { bar_x + 40. };
            ic.draw(ui, scr.p(x, bar_y + 8.), s * scr.sc, 0., false, WHITE);
        }
        if let Some(ic) = bf_icon {
            let (w, h) = ic.size();
            let s = 70. / h.max(1.);
            let x = if ratio >= 0.5 { bar_x + left_w - 8. - w * s * 0.5 } else { bar_x + bar_w - 40. };
            ic.draw(ui, scr.p(x, bar_y + 8.), s * scr.sc, 0., true, WHITE);
        }

        // 分数 / 准确率
        let acc = self.accuracy() * 100.;
        let shot_text = format!("Score: {}   Misses: {}   Accuracy: {:.1}%", self.score, self.misses, acc);
        ui.text(&shot_text)
            .pos(scr.p(24., 70.).x, scr.p(24., 70.).y)
            .anchor(0., 0.)
            .no_baseline()
            .size(0.034 * scr.sc * 70.)
            .color(WHITE)
            .draw();
        let song_text = format!("{}  [{}]  BPM {}  Speed {}", self.chart.song_name, self.chart.difficulty, self.chart.bpm as i32, self.chart.speed);
        ui.text(&song_text)
            .pos(scr.p(24., 112.).x, scr.p(24., 112.).y)
            .anchor(0., 0.)
            .no_baseline()
            .size(0.026 * scr.sc * 70.)
            .color(semi_white(0.75))
            .draw();

        // 连击 + 判定弹字
        if self.combo >= 2 && self.state == PlayState::Playing {
            let pop = 1.0 + self.combo_pop * 0.25;
            let combo_text = format!("{}", self.combo);
            let c = scr.p(W * 0.5 - 60., 330.);
            ui.text(&combo_text)
                .pos(c.x, c.y)
                .anchor(1., 0.5)
                .no_baseline()
                .size(0.075 * pop * scr.sc * 70.)
                .color(WHITE)
                .draw();
            let c2 = scr.p(W * 0.5 - 52., 330.);
            ui.text("COMBO")
                .pos(c2.x, c2.y)
                .anchor(0., 0.5)
                .no_baseline()
                .size(0.032 * scr.sc * 70.)
                .color(semi_white(0.85))
                .draw();
        }
        if let Some((j, t)) = self.judge_popup {
            let alpha = (t / 0.5).clamp(0., 1.);
            let c = scr.p(PLAYER_X[0] + 140., STRUM_Y + 360. - (0.6 - t) * 90.);
            let mut col = j.color();
            col.a = alpha;
            ui.text(j.label())
                .pos(c.x, c.y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.05 * scr.sc * 70.)
                .color(col)
                .draw();
        }

        // 倒计时 / GO!
        match self.state {
            PlayState::Countdown => {
                let remain = self.song_start - tm.now();
                let n = if remain > 2.0 { 3 } else if remain > 1.0 { 2 } else { 1 };
                let frac = remain - remain.floor();
                let pop = (0.8 + 0.4 * frac.max(0.).min(1.)) as f32;
                let c = scr.p(W * 0.5, 300.);
                ui.text(&format!("{n}"))
                    .pos(c.x, c.y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.16 * pop * scr.sc * 70.)
                    .color(WHITE)
                    .draw();
            }
            _ => {}
        }
        if self.go_flash > 0. {
            let c = scr.p(W * 0.5, 300.);
            let mut col = WHITE;
            col.a = (self.go_flash / 0.9).clamp(0., 1.);
            ui.text("GO!")
                .pos(c.x, c.y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.12 * scr.sc * 70.)
                .color(col)
                .draw();
        }

        // 结束 / GameOver 浮层
        match self.state {
            PlayState::GameOver => {
                ui.fill_rect(ui.screen_rect(), semi_black(0.72));
                let c = scr.p(W * 0.5, 250.);
                ui.text("GAME OVER")
                    .pos(c.x, c.y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.11 * scr.sc * 70.)
                    .color(Color::new(0.95, 0.28, 0.32, 1.))
                    .draw();
                let c2 = scr.p(W * 0.5, 360.);
                ui.text("按 R / Enter 重试    按 Esc 返回模组管理")
                    .pos(c2.x, c2.y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.04 * scr.sc * 70.)
                    .color(WHITE)
                    .draw();
            }
            PlayState::Result => {
                ui.fill_rect(ui.screen_rect(), semi_black(0.66));
                let c = scr.p(W * 0.5, 200.);
                ui.text("CLEAR!")
                    .pos(c.x, c.y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.1 * scr.sc * 70.)
                    .color(Color::new(0.3, 0.92, 0.7, 1.))
                    .draw();
                let lines = [
                    format!("Score: {}", self.score),
                    format!("Accuracy: {:.1}%", self.accuracy() * 100.),
                    format!("Max Combo: {}", self.max_combo),
                    format!("Misses: {}", self.misses),
                ];
                for (i, line) in lines.iter().enumerate() {
                    let c = scr.p(W * 0.5, 300. + i as f32 * 46.);
                    ui.text(line)
                        .pos(c.x, c.y)
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(0.045 * scr.sc * 70.)
                        .color(WHITE)
                        .draw();
                }
                let c = scr.p(W * 0.5, 520.);
                ui.text("按 R / Enter 重试    按 Esc 返回模组管理")
                    .pos(c.x, c.y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.04 * scr.sc * 70.)
                    .color(semi_white(0.85))
                    .draw();
            }
            _ => {}
        }

        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        std::mem::replace(&mut self.next, NextScene::None)
    }
}

impl FnfPlayScene {
    #[allow(clippy::too_many_arguments)]
    fn draw_note(&self, ui: &mut Ui, scr: &Screen, n: &RNote, x: f32, pos: f32, spd: f32, opponent: bool) {
        let lane = n.lane as usize;
        let y = STRUM_Y + spd * (n.time - pos);
        let tail_y = STRUM_Y + spd * (n.time + n.hold - pos);
        // 长条身子
        if n.hold > 0. && (n.state == NState::Pending || n.state == NState::Hold) {
            if tail_y > 0. && y < H + 100. {
                let top = y.max(-80.);
                let bot = tail_y;
                if bot > top {
                    if let Some(pp) = &self.skin.hold_piece[lane] {
                        // 用 hold piece 沿轨道按自身高度平铺
                        let (_, ph) = pp.size();
                        let piece_h = (ph * NOTE_SCALE).max(1.);
                        let mut cy = bot - piece_h * 0.5;
                        let tail_center_y = bot - piece_h * 0.5;
                        // 尾端
                        if let Some(te) = &self.skin.hold_end[lane] {
                            te.draw(ui, scr.p(x, tail_center_y), NOTE_SCALE * scr.sc, 0., false, WHITE);
                        }
                        while cy > top + piece_h * 0.5 {
                            pp.draw(ui, scr.p(x, cy), NOTE_SCALE * scr.sc, 0., false, WHITE);
                            cy -= piece_h;
                        }
                        let _ = tail_y;
                    } else {
                        let c = LANE_COLS[lane];
                        ui.fill_rect(
                            scr.r(x - 17., top, 34., bot - top),
                            Color::new(c.r, c.g, c.b, if opponent { 0.35 } else { 0.5 }),
                        );
                    }
                }
            }
        }
        // 音符头
        if n.state == NState::Pending || n.state == NState::Done {
            if y < -100. || y > H + 100. {
                return;
            }
            let color = if opponent { Color::new(1., 1., 1., 0.82) } else { WHITE };
            if let Some(sp) = &self.skin.note[lane] {
                sp.draw(ui, scr.p(x, y), NOTE_SCALE * scr.sc, 0., false, color);
            } else {
                draw_arrow_fallback(ui, scr, x, y, LANE_COLS[lane], false, 1.0);
            }
        }
    }
}

fn semi_black(a: f32) -> Color {
    Color::new(0., 0., 0., a)
}
fn semi_white(a: f32) -> Color {
    Color::new(1., 1., 1., a)
}

/// 没有任何贴图时兜底：按轨道颜色画一个菱形箭头块
fn draw_arrow_fallback(ui: &mut Ui, scr: &Screen, x: f32, y: f32, color: Color, pressed: bool, alpha: f32) {
    let c = if pressed { Color::new(1., 1., 1., 1.) } else { color };
    let r = 30.;
    let pts = [
        vec2(x, y - r),
        vec2(x + r, y),
        vec2(x, y + r),
        vec2(x - r, y),
    ];
    let mut path = lyon::path::Path::builder();
    let p0 = scr.p(pts[0].x, pts[0].y);
    path.begin(lyon::math::point(p0.x, p0.y));
    for pt in &pts[1..] {
        let q = scr.p(pt.x, pt.y);
        path.line_to(lyon::math::point(q.x, q.y));
    }
    path.end(true);
    let path = path.build();
    let mut col = c;
    col.a *= alpha;
    ui.fill_path(&path, col);
    if !pressed {
        // 内部小三角让形状更像方向箭头
        let inner = Color::new(0., 0., 0., 0.35 * alpha);
        let r2 = 11.;
        let pts2 = [vec2(x, y - r2), vec2(x + r2, y), vec2(x, y + r2), vec2(x - r2, y)];
        let mut path2 = lyon::path::Path::builder();
        let p0 = scr.p(pts2[0].x, pts2[0].y);
        path2.begin(lyon::math::point(p0.x, p0.y));
        for pt in &pts2[1..] {
            let q = scr.p(pt.x, pt.y);
            path2.line_to(lyon::math::point(q.x, q.y));
        }
        path2.end(true);
        ui.fill_path(&path2.build(), inner);
    }
}

/// 给模组管理页展示的一首“可玩”条目
#[derive(Clone)]
pub struct PlayRequest {
    pub mod_info: FnfModInfo,
    pub song: FnfSongEntry,
    pub difficulty: String,
}

pub fn prepare_scene(req: &PlayRequest) -> Result<FnfPlayScene> {
    let chart = super::mods::load_song_chart(&req.song, &req.difficulty)?;
    if chart.notes.is_empty() {
        return Err(anyhow!("这首谱面里一个音符都没有"));
    }
    let audio = req.song.audio(&req.mod_info.dir);
    FnfPlayScene::new(&req.mod_info, &req.song, &req.difficulty, chart, &audio)
}