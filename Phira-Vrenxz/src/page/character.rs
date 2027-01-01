//! 角色编辑页（Phira 原版角色详情的延伸）
//!
//! 主页点角色位是原版那套「滑出信息卡」，卡片下方那个标签原本是 change-char，
//! 这里换成「编辑」，点进来就是这个页面。视觉沿用原版卡片：半透明黑卡 + 左侧白条 + 行分隔线，
//! 名字 / 简介 / 立绘 / 位置都能改，立绘可以在背景上直接拖。

use super::{Page, SharedState};
use crate::{
    anim::Anim,
    character::{self, Character, BUILTINS},
    get_data_mut, save_data,
    threed::ThreeD,
};
use anyhow::Result;
use image::DynamicImage;
use inputbox::InputBox;
use macroquad::prelude::*;
use prpr::{
    ext::{semi_black, semi_white, RectExt, SafeTexture, ScaleType},
    scene::{request_file, request_input, return_file, return_input, show_error, show_message, take_file, take_input},
    task::Task,
    ui::{DRectButton, Ui},
};
use std::borrow::Cow;
use tracing::warn;

const FS_TITLE: f32 = 0.38;
const FS_LABEL: f32 = 0.32;
const FS_VALUE: f32 = 0.28;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Edit,
    Pick,
}

/// 原版信息卡的视觉（半透明黑卡 + 左白条 + 细分隔线），编辑时用更高一点的卡装下 5 行。
/// `p` 是从 0 到 1 的入场进度：卡从下方滑上来，跟主页那张详情卡一样。
fn card_rect(ui: &Ui, p: f32) -> Rect {
    let sh = ui.top * 2.;
    // 底下要给「完成」那一行留位置，所以别把卡撑满屏
    let h = (sh - 0.30).min(0.9);
    let y = -h * 0.5 + (1. - p) * 0.16;
    Rect::new(0.16, y, 0.6, h)
}

/// 卡片里的一行：左标签、右值，底部一条细分隔线
fn row(ui: &mut Ui, btn: &mut DRectButton, t: f32, r: Rect, label: &str, value: &str, accent: bool) {
    let accent_color = ui.accent();
    btn.build(ui, t, r, |ui, _| {
        ui.text(label)
            .pos(r.x, r.center().y)
            .anchor(0., 0.5)
            .no_baseline()
            .size(FS_LABEL)
            .color(semi_white(0.92))
            .draw();
        ui.text(value)
            .pos(r.right(), r.center().y)
            .anchor(1., 0.5)
            .no_baseline()
            .size(FS_VALUE)
            .max_width(r.w * 0.58)
            .color(if accent { accent_color } else { semi_white(0.55) })
            .draw();
        ui.fill_rect(Rect::new(r.x, r.bottom(), r.w, 0.0012), semi_white(0.08));
    });
}

/// 标签按钮的尺寸（文字 + 内边距，带一个能点住的最小值）
fn label_size(ui: &mut Ui, label: &str) -> (f32, f32) {
    let m = ui.text(label).pos(0., 0.).size(0.34).measure();
    ((m.w + 0.032).max(0.06), (m.h + 0.022).max(0.056))
}

/// 原版 change-char 那种「一行文字 + 半透明底」的按钮。返回渲染出来的宽度。
/// `y` 是按钮的**上边**，命中区就是整条半透明底，点文字边上也算。
fn label_btn(ui: &mut Ui, btn: &mut DRectButton, x: f32, y: f32, label: &str, color: Color) -> f32 {
    let (w, h) = label_size(ui, label);
    let r = Rect::new(x, y, w, h);
    ui.fill_rect(r, semi_black(0.2));
    btn.inner.set(ui, r);
    ui.text(label)
        .pos(r.center().x, r.center().y)
        .anchor(0.5, 0.5)
        .no_baseline()
        .size(0.34)
        .color(color)
        .draw();
    w
}

pub struct CharacterPage {
    mode: Mode,
    ch: Option<Character>,
    tex: Option<(String, SafeTexture)>,
    task: Option<Task<Result<(String, DynamicImage)>>>,
    fail: Option<String>,

    thumbs: Vec<SafeTexture>,
    thumb_task: Option<Task<Result<Vec<DynamicImage>>>>,

    adjust: bool,
    drag: Option<(Vec2, [f32; 3])>,
    last_art: Rect,

    /// 卡片入场进度（0 → 1）
    card_p: Anim<f32>,
    /// 入场动画只在第一次 update 启动一次
    entered: bool,
    /// 原版那种跟着指针走的 3D 倾斜
    tilt: ThreeD,

    btn_role: DRectButton,
    btn_name: DRectButton,
    btn_artist: DRectButton,
    btn_designer: DRectButton,
    btn_intro: DRectButton,
    btn_illust: DRectButton,
    btn_pos: DRectButton,
    btn_done: DRectButton,
    btn_back: DRectButton,
    btn_reset: DRectButton,
    btn_zoom_out: DRectButton,
    btn_zoom_in: DRectButton,
    pick_btns: Vec<DRectButton>,
    /// 没角色时按「返回」直接退出这个页面
    pop: bool,
}

impl CharacterPage {
    pub fn new() -> Self {
        let ch = character::current();
        let mut tilt = ThreeD::new();
        tilt.angle = 0.12;
        Self {
            mode: if ch.is_some() { Mode::Edit } else { Mode::Pick },
            ch,
            tex: None,
            task: None,
            fail: None,
            thumbs: Vec::new(),
            thumb_task: None,
            adjust: false,
            drag: None,
            last_art: Rect::new(-1., 1., 0., 0.),
            card_p: Anim::new(1.),
            entered: false,
            tilt,
            btn_role: DRectButton::new(),
            btn_name: DRectButton::new(),
            btn_artist: DRectButton::new(),
            btn_designer: DRectButton::new(),
            btn_intro: DRectButton::new(),
            btn_illust: DRectButton::new(),
            btn_pos: DRectButton::new(),
            btn_done: DRectButton::new(),
            btn_back: DRectButton::new(),
            btn_reset: DRectButton::new(),
            btn_zoom_out: DRectButton::new(),
            btn_zoom_in: DRectButton::new(),
            pick_btns: std::iter::repeat_with(DRectButton::new).take(BUILTINS.len() + 1).collect(),
            pop: false,
        }
    }

    fn commit(&mut self) {
        let ch = self.ch.clone();
        get_data_mut().character = ch;
        if let Err(err) = save_data() {
            warn!(?err, "failed to save character");
        }
    }

    fn set_character(&mut self, ch: Option<Character>) {
        self.ch = ch;
        self.adjust = false;
        self.drag = None;
        self.tex = None;
        self.fail = None;
        self.commit();
    }

    fn zoom(&mut self, k: f32) {
        if let Some(c) = self.ch.as_mut() {
            c.illu_adjust[2] = (c.illu_adjust[2] * k).clamp(0.4, 2.6);
            self.commit();
        }
    }
}

impl Page for CharacterPage {
    fn label(&self) -> Cow<'static, str> {
        crate::tr!("角色").into()
    }

    fn on_back_pressed(&mut self, _s: &mut SharedState) -> bool {
        if self.mode == Mode::Pick && self.ch.is_some() {
            self.mode = Mode::Edit;
            return true;
        }
        false
    }

    fn next_page(&mut self) -> super::NextPage {
        if self.pop {
            self.pop = false;
            super::NextPage::Pop
        } else {
            super::NextPage::None
        }
    }

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        // 入场：卡片从下方滑上来（只在第一次进来时跑一次）
        if !self.entered {
            self.entered = true;
            self.card_p.start(0., 1., s.t, 0.45);
        }

        // 立绘贴图
        let want = self.ch.as_ref().map(|it| it.key());
        match (&want, &self.tex) {
            (Some(key), Some((cur, _))) if cur == key => {}
            (Some(key), _) => {
                if self.task.is_none() && self.fail.as_ref() != Some(key) {
                    let c = self.ch.clone().unwrap();
                    self.task = Some(Task::new(async move { Ok((c.key(), c.load_illust()?)) }));
                }
            }
            (None, Some(_)) => self.tex = None,
            (None, None) => {}
        }
        if let Some(task) = &mut self.task {
            if let Some(res) = task.take() {
                match res {
                    Ok((key, img)) => {
                        self.tex = Some((key, img.into()));
                        self.fail = None;
                    }
                    Err(err) => {
                        warn!(?err, "failed to load character illustration");
                        self.fail = want.clone();
                    }
                }
                self.task = None;
            }
        }

        // 选择列表缩略图
        if self.mode == Mode::Pick && self.thumbs.is_empty() && self.thumb_task.is_none() {
            self.thumb_task = Some(Task::new(async {
                let mut out = Vec::new();
                for b in BUILTINS {
                    let img = image::load_from_memory(prpr::pack::resource(b.png).unwrap_or(&[]))?;
                    out.push(img.resize(240, 288, image::imageops::FilterType::Triangle));
                }
                Ok(out)
            }));
        }
        if let Some(task) = &mut self.thumb_task {
            if let Some(res) = task.take() {
                if let Ok(list) = res {
                    self.thumbs = list.into_iter().map(|it| it.into()).collect();
                }
                self.thumb_task = None;
            }
        }

        let _ = s;

        // 名字 / 简介
        if let Some((id, text)) = take_input() {
            let mut done = false;
            if id == "char_name" {
                if let Some(c) = self.ch.as_mut() {
                    c.name = text;
                    done = true;
                }
            } else if id == "char_intro" {
                if let Some(c) = self.ch.as_mut() {
                    c.intro = text;
                    done = true;
                }
            } else if id == "char_artist" {
                if let Some(c) = self.ch.as_mut() {
                    c.artist = text;
                    done = true;
                }
            } else if id == "char_designer" {
                if let Some(c) = self.ch.as_mut() {
                    c.designer = text;
                    done = true;
                }
            } else {
                return_input(id, text);
            }
            if done {
                self.commit();
            }
        }

        // 立绘导入
        if let Some((id, path)) = take_file() {
            if id == "char_illust" {
                match character::import_illust(&path) {
                    Ok(rel) => {
                        if let Some(c) = self.ch.as_mut() {
                            c.illust = rel;
                            c.illu_adjust = [0., 0., 1.];
                        }
                        self.tex = None;
                        self.fail = None;
                        self.commit();
                        show_message(crate::tr!("立绘已导入")).ok();
                    }
                    Err(err) => show_error(err.context(crate::tr!("立绘导入失败"))),
                }
            } else {
                return_file(id, path);
            }
        }

        Ok(())
    }

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        let t = s.t;

        // 3D 倾斜跟着指针走（不吃触摸）
        self.tilt.touch(touch, t);

        // 位置调整态：直接在背景上拖立绘
        if self.mode == Mode::Edit && self.adjust {
            match touch.phase {
                TouchPhase::Started => {
                    if self.last_art.contains(touch.position) && self.drag.is_none() {
                        let base = self.ch.as_ref().map_or([0., 0., 1.], |it| it.illu_adjust);
                        self.drag = Some((touch.position, base));
                        return Ok(true);
                    }
                }
                TouchPhase::Moved | TouchPhase::Stationary => {
                    if let Some((start, base)) = self.drag {
                        let d = touch.position - start;
                        if let Some(c) = self.ch.as_mut() {
                            c.illu_adjust[0] = base[0] + d.x;
                            c.illu_adjust[1] = base[1] + d.y;
                        }
                        return Ok(true);
                    }
                }
                TouchPhase::Ended | TouchPhase::Cancelled => {
                    if self.drag.take().is_some() {
                        self.commit();
                        return Ok(true);
                    }
                }
            }
        }

        match self.mode {
            Mode::Edit => {
                if self.btn_done.touch(touch, t) {
                    // 「完成」= 存盘并回到主页（改动本来就是实时存的）
                    self.commit();
                    self.pop = true;
                    return Ok(true);
                }
                if self.btn_role.touch(touch, t) {
                    self.mode = Mode::Pick;
                    return Ok(true);
                }
                let Some(c) = self.ch.clone() else {
                    self.mode = Mode::Pick;
                    return Ok(true);
                };
                if self.btn_name.touch(touch, t) {
                    request_input(
                        "char_name",
                        InputBox::new()
                            .title(crate::tr!("角色名字"))
                            .default_text(c.display_name().to_owned()),
                    );
                    return Ok(true);
                }
                if self.btn_artist.touch(touch, t) {
                    request_input(
                        "char_artist",
                        InputBox::new()
                            .title(crate::tr!("角色画师"))
                            .default_text(c.artist().to_owned()),
                    );
                    return Ok(true);
                }
                if self.btn_designer.touch(touch, t) {
                    request_input(
                        "char_designer",
                        InputBox::new()
                            .title(crate::tr!("角色设计"))
                            .default_text(c.designer().to_owned()),
                    );
                    return Ok(true);
                }
                if self.btn_intro.touch(touch, t) {
                    request_input(
                        "char_intro",
                        InputBox::new()
                            .title(crate::tr!("角色简介"))
                            .mode(inputbox::InputMode::Multiline)
                            .default_text(c.display_intro().to_owned()),
                    );
                    return Ok(true);
                }
                if self.btn_illust.touch(touch, t) {
                    request_file("char_illust");
                    return Ok(true);
                }
                if self.btn_pos.touch(touch, t) {
                    self.adjust = !self.adjust;
                    self.drag = None;
                    return Ok(true);
                }
                if self.adjust {
                    if self.btn_reset.touch(touch, t) {
                        if let Some(c) = self.ch.as_mut() {
                            c.illu_adjust = [0., 0., 1.];
                        }
                        self.commit();
                        return Ok(true);
                    }
                    if self.btn_zoom_out.touch(touch, t) {
                        self.zoom(1. / 1.06);
                        return Ok(true);
                    }
                    if self.btn_zoom_in.touch(touch, t) {
                        self.zoom(1.06);
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Mode::Pick => {
                if self.btn_back.touch(touch, t) {
                    if self.ch.is_some() {
                        self.mode = Mode::Edit;
                    } else {
                        self.pop = true;
                    }
                    return Ok(true);
                }
                for i in 0..self.pick_btns.len() {
                    if self.pick_btns[i].touch(touch, t) {
                        if i == 0 {
                            self.set_character(None);
                            // 没有角色就没有可编辑的东西，直接退出
                            self.pop = true;
                            return Ok(true);
                        }
                        let id = BUILTINS[i - 1].id;
                        self.set_character(Character::from_builtin(id));
                        self.mode = Mode::Edit;
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;

        // ==== 背景立绘（位置调整时就在这上面拖） ====
        let art = character::art_rect(ui, self.ch.as_ref(), 1.);
        self.last_art = art;
        if let Some((_, tex)) = &self.tex {
            ui.fill_rect(ui.screen_rect(), (**tex, art, ScaleType::CropCenter, WHITE));
        }
        ui.fill_rect(ui.screen_rect(), semi_black(if self.ch.is_some() { 0.30 } else { 0.55 }));
        if self.mode == Mode::Edit && self.adjust {
            ui.stroke_path(&art.rounded(0.01), 0.0016, semi_white(0.4));
        }

        // ==== 原版那张 3D 卡 ====
        let cp = self.card_p.now(t);
        let card = card_rect(ui, cp);
        let mat = self.tilt.now(ui, card, t);
        let gl = unsafe { get_internal_gl() }.quad_gl;
        gl.push_model_matrix(mat);

        ui.alpha(cp.clamp(0., 1.), |ui| {
            ui.fill_rect(card, semi_black(0.3));
            ui.fill_rect(Rect::new(card.x, card.y, 0.01, card.h), WHITE);

            let mut inner = card.feather(-0.03);
            inner.x += 0.012;
            inner.w -= 0.012;

            match self.mode {
                Mode::Edit => self.render_edit(ui, t, card, inner),
                Mode::Pick => self.render_pick(ui, t, card, inner),
            }
        });

        gl.pop_model_matrix();

        Ok(())
    }
}

impl CharacterPage {
    fn render_edit(&mut self, ui: &mut Ui, t: f32, card: Rect, inner: Rect) {
        let Some(c) = self.ch.clone() else {
            return;
        };

        ui.text(crate::tr!("编辑角色"))
            .pos(inner.x, inner.y + 0.042)
            .anchor(0., 1.)
            .no_baseline()
            .size(FS_TITLE)
            .color(WHITE)
            .draw_using(&prpr::core::BOLD_FONT);

        let top = inner.y + 0.062;
        let avail = inner.bottom() - top;
        // 简介面板先拿三成高度，剩下六行（角色/名字/Artist/Designer/立绘/位置）再均分。
        // 关键是两者加起来恒等于 avail：以前行高有 0.075 的下限、面板有 0.16 的下限，
        // 卡片一矮（宽屏手机）就顶出去，立绘/位置会压到简介框和「完成」上。
        let n_rows = 6.;
        let mut panel_h = (avail * 0.30).clamp(0.10, 0.26);
        let mut row_h = ((avail - panel_h) / n_rows).max(0.03);
        panel_h = (avail - row_h * n_rows).max(0.06);
        row_h = ((avail - panel_h) / n_rows).max(0.03);
        let mut y = top;

        let role = c.display_name().to_owned();
        row(ui, &mut self.btn_role, t, Rect::new(inner.x, y, inner.w, row_h), crate::tr!("角色"), &role, false);
        y += row_h;
        row(ui, &mut self.btn_name, t, Rect::new(inner.x, y, inner.w, row_h), crate::tr!("名字"), c.display_name(), false);
        y += row_h;
        row(ui, &mut self.btn_artist, t, Rect::new(inner.x, y, inner.w, row_h), "Artist", c.artist(), false);
        y += row_h;
        row(ui, &mut self.btn_designer, t, Rect::new(inner.x, y, inner.w, row_h), "Designer", c.designer(), false);
        y += row_h;

        // 简介：一整块会随卡片高度拉伸的面板，底色是竖向渐变，点一下进多行输入
        let intro = c.display_intro().to_owned();
        let pr = Rect::new(inner.x, y, inner.w, panel_h);
        ui.fill_rect(pr, (semi_black(0.06), (pr.x, pr.y), semi_black(0.42), (pr.x, pr.bottom())));
        ui.stroke_path(&pr.rounded(0.008), 0.0012, semi_white(0.10));
        ui.text(crate::tr!("简介"))
            .pos(pr.x + 0.018, pr.y + 0.032)
            .anchor(0., 0.)
            .no_baseline()
            .size(0.24)
            .color(semi_white(0.40))
            .draw();
        ui.scissor(pr, |ui| {
            let text_r = Rect::new(pr.x + 0.018, pr.y + 0.05, pr.w - 0.036, pr.h - 0.06);
            if intro.trim().is_empty() {
                ui.text(crate::tr!("点这里写简介"))
                    .pos(text_r.x, text_r.y + 0.02)
                    .anchor(0., 0.)
                    .no_baseline()
                    .size(FS_VALUE)
                    .max_width(text_r.w)
                    .color(semi_white(0.30))
                    .draw();
            } else {
                ui.text(&intro)
                    .pos(text_r.x, text_r.y + 0.02)
                    .anchor(0., 0.)
                    .no_baseline()
                    .size(FS_VALUE)
                    .max_width(text_r.w)
                    .multiline()
                    .color(semi_white(0.85))
                    .draw();
            }
        });
        // 长简介放不下时靠底部渐变收边，不然会被硬切一行
        let fade_h = 0.05;
        let fade = Rect::new(pr.x, pr.bottom() - fade_h, pr.w, fade_h);
        ui.fill_rect(
            fade,
            (
                semi_black(0.),
                (fade.x, fade.y),
                semi_black(0.55),
                (fade.x, fade.bottom()),
            ),
        );
        self.btn_intro.build(ui, t, pr, |ui, _| {
            ui.fill_rect(pr, semi_white(0.02));
        });
        y += panel_h;

        let illust_val = if c.has_custom_illust() {
            crate::tr!("自定义立绘").to_owned()
        } else {
            crate::tr!("内置立绘").to_owned()
        };
        row(ui, &mut self.btn_illust, t, Rect::new(inner.x, y, inner.w, row_h), crate::tr!("立绘"), &illust_val, false);
        y += row_h;
        let pos_val = if self.adjust { crate::tr!("拖动中…") } else { crate::tr!("调整") };
        row(ui, &mut self.btn_pos, t, Rect::new(inner.x, y, inner.w, row_h), crate::tr!("位置"), pos_val, self.adjust);

        // 卡下面那行标签：平时只有「完成」，调位置时把 重置/－/＋ 排在左边
        let by = card.bottom() + 0.022;
        let done = crate::tr!("完成");
        let (done_w, _) = label_size(ui, &done);
        if self.adjust {
            let mut x = card.x + 0.01;
            x += label_btn(ui, &mut self.btn_reset, x, by, crate::tr!("重置位置"), WHITE) + 0.03;
            x += label_btn(ui, &mut self.btn_zoom_out, x, by, "－", WHITE) + 0.02;
            label_btn(ui, &mut self.btn_zoom_in, x, by, "＋", WHITE);
        }
        label_btn(ui, &mut self.btn_done, card.right() - 0.02 - done_w, by, &done, WHITE);
    }

    fn render_pick(&mut self, ui: &mut Ui, t: f32, card: Rect, inner: Rect) {
        ui.text(crate::tr!("选择角色"))
            .pos(inner.x, inner.y + 0.042)
            .anchor(0., 1.)
            .no_baseline()
            .size(FS_TITLE)
            .color(WHITE)
            .draw_using(&prpr::core::BOLD_FONT);

        let top = inner.y + 0.062;
        let n = BUILTINS.len() + 1;
        let row_h = ((inner.bottom() - top) / n as f32).clamp(0.06, 0.16);
        let thumbs = self.thumbs.clone();

        for i in 0..n {
            let r = Rect::new(inner.x, top + i as f32 * row_h, inner.w, row_h);
            let selected = match (i, &self.ch) {
                (0, None) => true,
                (0, Some(_)) => false,
                (_, Some(c)) => c.id == BUILTINS[i - 1].id,
                (_, None) => false,
            };
            self.pick_btns[i].build(ui, t, r, |ui, _| {
                ui.fill_rect(Rect::new(r.x, r.bottom(), r.w, 0.0012), semi_white(0.08));
                if i == 0 {
                    ui.text(crate::tr!("无角色"))
                        .pos(r.x, r.center().y)
                        .anchor(0., 0.5)
                        .no_baseline()
                        .size(FS_LABEL)
                        .color(if selected { WHITE } else { semi_white(0.55) })
                        .draw();
                } else {
                    let b = &BUILTINS[i - 1];
                    let ih = row_h * 0.86;
                    let iw = ih * 0.833;
                    let ir = Rect::new(r.x, r.center().y - ih * 0.5, iw, ih);
                    if let Some(tex) = thumbs.get(i - 1) {
                        ui.fill_rect(ir, (**tex, ir, ScaleType::Fit, WHITE));
                    }
                    ui.text(b.name)
                        .pos(ir.right() + 0.024, r.center().y)
                        .anchor(0., 0.5)
                        .no_baseline()
                        .size(FS_LABEL)
                        .max_width(r.w - iw - 0.06)
                        .color(if selected { WHITE } else { semi_white(0.75) })
                        .draw();
                }
                if selected {
                    ui.text("✓")
                        .pos(r.right(), r.center().y)
                        .anchor(1., 0.5)
                        .no_baseline()
                        .size(0.28)
                        .color(WHITE)
                        .draw();
                }
            });
        }

        let _ = label_btn(ui, &mut self.btn_back, card.x + 0.01, card.bottom() + 0.022, crate::tr!("返回"), WHITE);
    }
}
