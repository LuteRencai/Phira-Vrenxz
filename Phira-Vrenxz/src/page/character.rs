//! 角色页（对应 Phira 原版的角色详情）
//!
//! - 左边是角色立绘（编辑态可以把立绘拖到位）
//! - 左下角是名字 + 作者，右边一块半透明面板放简介
//! - 底部「编辑」进编辑态：名字、简介、立绘（玩家导入）、位置都能改
//! - 「更换角色」在 Phira 原版四个角色之间切换（外加「无角色」）

use super::{Page, SharedState};
use crate::{
    character::{self, Character, BUILTINS},
    get_data_mut, save_data,
};
use anyhow::Result;
use image::DynamicImage;
use inputbox::InputBox;
use macroquad::prelude::*;
use prpr::{
    ext::{semi_black, semi_white, RectExt, SafeTexture, ScaleType},
    scene::{request_file, request_input, return_file, return_input, show_error, show_message, take_file, take_input},
    task::Task,
    ui::{DRectButton, Scroll, Ui},
};
use std::borrow::Cow;
use tracing::warn;

const FS_NAME: f32 = 0.78;
const FS_META: f32 = 0.24;
const FS_BODY: f32 = 0.34;
const FS_ROW: f32 = 0.32;
const FS_VAL: f32 = 0.28;
const FS_BTN: f32 = 0.32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    View,
    Edit,
    Pick,
}

pub struct CharacterPage {
    mode: Mode,
    ch: Option<Character>,
    tex: Option<(String, SafeTexture)>,
    task: Option<Task<Result<(String, DynamicImage)>>>,
    fail: Option<String>,

    thumbs: Vec<SafeTexture>,
    thumb_task: Option<Task<Result<Vec<DynamicImage>>>>,

    scroll: Scroll,
    adjust: bool,
    drag: Option<(Vec2, [f32; 3])>,
    /// 上一帧立绘的落点（拖动命中用）
    last_art: Rect,

    btn_edit: DRectButton,
    btn_pick: DRectButton,
    btn_done: DRectButton,
    btn_pick_back: DRectButton,
    btn_name: DRectButton,
    btn_intro: DRectButton,
    btn_illust: DRectButton,
    btn_pos: DRectButton,
    btn_reset_pos: DRectButton,
    btn_zoom_out: DRectButton,
    btn_zoom_in: DRectButton,
    pick_btns: Vec<DRectButton>,
}

impl CharacterPage {
    pub fn new() -> Self {
        let ch = character::current();
        Self {
            mode: if ch.is_some() { Mode::View } else { Mode::Pick },
            ch,
            tex: None,
            task: None,
            fail: None,
            thumbs: Vec::new(),
            thumb_task: None,
            scroll: Scroll::new(),
            adjust: false,
            drag: None,
            last_art: Rect::new(-1., 1., 0., 0.),
            btn_edit: DRectButton::new(),
            btn_pick: DRectButton::new(),
            btn_done: DRectButton::new(),
            btn_pick_back: DRectButton::new(),
            btn_name: DRectButton::new(),
            btn_intro: DRectButton::new(),
            btn_illust: DRectButton::new(),
            btn_pos: DRectButton::new(),
            btn_reset_pos: DRectButton::new(),
            btn_zoom_out: DRectButton::new(),
            btn_zoom_in: DRectButton::new(),
            pick_btns: std::iter::repeat_with(DRectButton::new).take(BUILTINS.len() + 1).collect(),
        }
    }

    /// 把当前编辑结果写回存档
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

/// 右侧信息面板
fn panel_rect(ui: &Ui) -> Rect {
    let sh = ui.top * 2.;
    if sh > 1.45 {
        // 竖屏：底部抽屉，立绘留在上面
        Rect::new(-0.93, ui.top - sh * 0.42, 1.86, sh * 0.42)
    } else {
        Rect::new(0.28, -ui.top + 0.14, 0.64, sh - 0.30)
    }
}

fn pill(ui: &mut Ui, btn: &mut DRectButton, t: f32, r: Rect, label: &str, fill: Color, fg: Color) {
    btn.config.radius = r.h * 0.5;
    btn.build(ui, t, r, |ui, path| {
        ui.fill_path(&path, fill);
        ui.stroke_path(&path, 0.0011, semi_white(0.12));
        ui.text(label)
            .pos(r.center().x, r.center().y)
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(FS_BTN)
            .color(fg)
            .max_width(r.w * 0.88)
            .draw();
    });
}

/// 编辑态的一行：左标签右值
fn setting_row(ui: &mut Ui, btn: &mut DRectButton, t: f32, r: Rect, label: &str, value: &str, highlight: bool) {
    btn.config.radius = 0.014;
    let accent = ui.accent();
    btn.build(ui, t, r, |ui, path| {
        ui.fill_path(&path, semi_white(if highlight { 0.08 } else { 0.05 }));
        ui.stroke_path(&path, 0.0011, semi_white(0.10));
        ui.text(label)
            .pos(r.x + 0.026, r.center().y)
            .anchor(0., 0.5)
            .no_baseline()
            .size(FS_ROW)
            .color(WHITE)
            .draw();
        ui.text(value)
            .pos(r.right() - 0.026, r.center().y)
            .anchor(1., 0.5)
            .no_baseline()
            .size(FS_VAL)
            .max_width(r.w * 0.5)
            .color(if highlight {
                crate::mp::theme::primary(accent)
            } else {
                semi_white(0.6)
            })
            .draw();
    });
}

impl Page for CharacterPage {
    fn label(&self) -> Cow<'static, str> {
        crate::tr!("角色").into()
    }

    fn on_back_pressed(&mut self, _s: &mut SharedState) -> bool {
        if self.mode != Mode::View {
            self.mode = if self.ch.is_some() { Mode::View } else { Mode::Pick };
            self.adjust = false;
            self.drag = None;
            return true;
        }
        false
    }

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        self.scroll.update(t);

        // 立绘贴图：换角色 / 换立绘 / 重置之后键会变，重新解码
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

        // 选择列表缩略图（解码一次，缩到 240 宽省显存）
        if self.mode == Mode::Pick && self.thumbs.is_empty() && self.thumb_task.is_none() {
            self.thumb_task = Some(Task::new(async {
                let mut out = Vec::new();
                for b in BUILTINS {
                    let img = image::load_from_memory(b.png)?;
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

        // 名字 / 简介输入回包
        if let Some((id, text)) = take_input() {
            if id == "char_name" {
                if let Some(c) = self.ch.as_mut() {
                    c.name = text;
                }
                self.commit();
            } else if id == "char_intro" {
                if let Some(c) = self.ch.as_mut() {
                    c.intro = text;
                }
                self.commit();
            } else {
                return_input(id, text);
            }
        }

        // 立绘导入回包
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

        // 拖动立绘改位置（只在编辑态 + 位置调整模式里生效）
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
            Mode::Pick => {
                if self.btn_pick_back.touch(touch, t) {
                    self.mode = if self.ch.is_some() { Mode::View } else { Mode::Pick };
                    return Ok(true);
                }
                for i in 0..self.pick_btns.len() {
                    if self.pick_btns[i].touch(touch, t) {
                        if i == 0 {
                            self.set_character(None);
                        } else {
                            let id = BUILTINS[i - 1].id;
                            self.set_character(Character::from_builtin(id));
                        }
                        self.mode = Mode::View;
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Mode::View => {
                if self.btn_pick.touch(touch, t) {
                    self.mode = Mode::Pick;
                    return Ok(true);
                }
                if self.btn_edit.touch(touch, t) {
                    self.mode = Mode::Edit;
                    self.adjust = false;
                    return Ok(true);
                }
                if self.scroll.touch(touch, t) {
                    return Ok(true);
                }
                Ok(false)
            }
            Mode::Edit => {
                if self.btn_done.touch(touch, t) {
                    self.mode = Mode::View;
                    self.adjust = false;
                    self.drag = None;
                    self.commit();
                    return Ok(true);
                }
                let ch = self.ch.clone();
                let Some(c) = ch.as_ref() else {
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
                    return Ok(true);
                }
                if self.btn_reset_pos.touch(touch, t) {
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
                Ok(false)
            }
        }
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        let sr = ui.screen_rect();
        let panel = panel_rect(ui);

        // 背景：竖向压暗，保证左下角的名字和右边面板上的字都读得清
        ui.fill_rect(
            sr,
            (
                semi_black(0.0),
                (sr.x, sr.y),
                semi_black(0.58),
                (sr.x, sr.bottom()),
            ),
        );

        // ==== 立绘 ====
        let art = character::art_rect(ui, self.ch.as_ref());
        self.last_art = art;
        ui.scissor(sr, |ui| {
            if let Some((_, tex)) = &self.tex {
                ui.fill_rect(art, (**tex, art, ScaleType::CropCenter, WHITE));
            }
            if self.mode == Mode::Edit && self.adjust {
                ui.stroke_path(&art.rounded(0.01), 0.0016, semi_white(0.55));
            }
        });

        // ==== 左下角：名字 + 作者（竖屏时压在抽屉上沿） ====
        let (name_bottom, meta_bottom) = if panel.y > 0. {
            let mb = panel.y - 0.045;
            (mb - FS_META - 0.03, mb)
        } else {
            (0.53, 0.53 - FS_NAME - 0.02)
        };
        if let Some(c) = self.ch.clone() {
            ui.text(c.display_name())
                .pos(-0.94, name_bottom)
                .anchor(0., 1.)
                .size(FS_NAME)
                .max_width(1.04)
                .color(WHITE)
                .draw_using(&prpr::core::BOLD_FONT);
            let meta = if c.artist().is_empty() {
                String::new()
            } else {
                format!("Artist: {}  ·  Designer: {}", c.artist(), c.designer())
            };
            if !meta.is_empty() {
                ui.text(&meta)
                    .pos(-0.94, meta_bottom)
                    .anchor(0., 1.)
                    .size(FS_META)
                    .max_width(1.04)
                    .color(semi_white(0.55))
                    .draw();
            }
        } else {
            // 无角色：在角色位留一个很淡的加号，提示这里能点
            let cx = -0.42;
            let cy = panel.center().y;
            let a = semi_white(0.20);
            ui.fill_rect(Rect::new(cx - 0.0008, cy - 0.05, 0.0016, 0.1), a);
            ui.fill_rect(Rect::new(cx - 0.05, cy - 0.0008, 0.1, 0.0016), a);
            ui.text(crate::tr!("角色"))
                .pos(cx, cy - 0.075)
                .anchor(0.5, 1.)
                .no_baseline()
                .size(0.28)
                .color(semi_white(0.22))
                .draw();
        }

        // ==== 右侧面板 ====
        ui.fill_path(&panel.rounded(0.03), semi_black(0.45));
        ui.stroke_path(&panel.rounded(0.03), 0.0012, semi_white(0.10));

        match self.mode {
            Mode::View => self.render_view(ui, t, panel),
            Mode::Edit => self.render_edit(ui, t, panel),
            Mode::Pick => self.render_pick(ui, t, panel),
        }

        // ==== 面板下方按钮 ====
        let bh = 0.076;
        let by = panel.bottom() + 0.018;
        let accent = ui.accent();
        match self.mode {
            Mode::View => {
                let pick_w = (panel.w * 0.52).max(0.30);
                let edit_w = (panel.w - pick_w - 0.014).max(0.16);
                let pick_r = Rect::new(panel.right() - pick_w, by, pick_w, bh);
                let edit_r = Rect::new(pick_r.x - 0.014 - edit_w, by, edit_w, bh);
                pill(
                    ui,
                    &mut self.btn_pick,
                    t,
                    pick_r,
                    crate::tr!("更换角色"),
                    semi_white(0.12),
                    WHITE,
                );
                pill(
                    ui,
                    &mut self.btn_edit,
                    t,
                    edit_r,
                    crate::tr!("编辑"),
                    crate::mp::theme::primary(accent),
                    WHITE,
                );
            }
            Mode::Edit => {
                let done_r = Rect::new(panel.right() - 0.24, by, 0.24, bh);
                pill(
                    ui,
                    &mut self.btn_done,
                    t,
                    done_r,
                    crate::tr!("完成"),
                    crate::mp::theme::primary(accent),
                    WHITE,
                );
            }
            Mode::Pick => {
                let back_r = Rect::new(panel.right() - 0.20, by, 0.20, bh);
                pill(
                    ui,
                    &mut self.btn_pick_back,
                    t,
                    back_r,
                    crate::tr!("返回"),
                    semi_white(0.12),
                    WHITE,
                );
            }
        }

        Ok(())
    }
}

impl CharacterPage {
    fn render_view(&mut self, ui: &mut Ui, _t: f32, panel: Rect) {
        let inner = panel.feather(-0.05);
        let Some(c) = self.ch.clone() else {
            ui.text(crate::tr!("还没有角色"))
                .pos(inner.x, inner.y)
                .anchor(0., 0.)
                .no_baseline()
                .size(0.40)
                .color(semi_white(0.75))
                .draw();
            ui.text(crate::tr!("点「更换角色」挑一个"))
                .pos(inner.x, inner.y + 0.075)
                .anchor(0., 0.)
                .no_baseline()
                .size(0.26)
                .color(semi_white(0.45))
                .draw();
            return;
        };

        ui.text(crate::tr!("简介"))
            .pos(inner.x, inner.y)
            .anchor(0., 0.)
            .no_baseline()
            .size(0.24)
            .color(semi_white(0.40))
            .draw();
        let y = inner.y + 0.055;
        ui.fill_rect(Rect::new(inner.x, y, inner.w, 0.0012), semi_white(0.12));

        let intro_r = Rect::new(inner.x, y + 0.028, inner.w, (inner.bottom() - y - 0.028).max(0.06));
        let text = c.display_intro().to_owned();
        if text.trim().is_empty() {
            ui.text(crate::tr!("暂无简介，点「编辑」写一段"))
                .pos(intro_r.x, intro_r.y)
                .anchor(0., 0.)
                .no_baseline()
                .size(0.28)
                .max_width(intro_r.w)
                .color(semi_white(0.38))
                .draw();
            return;
        }

        self.scroll.size((intro_r.w, intro_r.h));
        ui.scope(|ui| {
            ui.dx(intro_r.x);
            ui.dy(intro_r.y);
            self.scroll.render(ui, |ui| {
                let m = ui
                    .text(&text)
                    .pos(0., 0.)
                    .anchor(0., 0.)
                    .size(FS_BODY)
                    .max_width(intro_r.w)
                    .multiline()
                    .color(semi_white(0.86))
                    .draw();
                (intro_r.w, m.h + 0.03)
            });
        });
    }

    fn render_edit(&mut self, ui: &mut Ui, t: f32, panel: Rect) {
        let inner = panel.feather(-0.05);
        let Some(c) = self.ch.clone() else {
            return;
        };

        let row_h = 0.086;
        let gap = 0.012;
        let mut y = inner.y;

        let intro_val = if c.display_intro().trim().is_empty() {
            crate::tr!("未设置").to_owned()
        } else {
            let s: String = c.display_intro().chars().take(12).collect();
            format!("{s}…")
        };
        let illust_val = if c.has_custom_illust() {
            crate::tr!("自定义立绘").to_owned()
        } else {
            crate::tr!("内置立绘").to_owned()
        };
        let pos_val = if self.adjust { crate::tr!("拖动中…") } else { crate::tr!("调整") };

        setting_row(
            ui,
            &mut self.btn_name,
            t,
            Rect::new(inner.x, y, inner.w, row_h),
            crate::tr!("名字"),
            c.display_name(),
            false,
        );
        y += row_h + gap;
        setting_row(
            ui,
            &mut self.btn_intro,
            t,
            Rect::new(inner.x, y, inner.w, row_h),
            crate::tr!("简介"),
            &intro_val,
            false,
        );
        y += row_h + gap;
        setting_row(
            ui,
            &mut self.btn_illust,
            t,
            Rect::new(inner.x, y, inner.w, row_h),
            crate::tr!("立绘"),
            &illust_val,
            false,
        );
        y += row_h + gap;
        setting_row(
            ui,
            &mut self.btn_pos,
            t,
            Rect::new(inner.x, y, inner.w, row_h),
            crate::tr!("位置"),
            pos_val,
            self.adjust,
        );
        y += row_h + 0.026;

        if self.adjust {
            ui.text(crate::tr!("拖动立绘调整位置"))
                .pos(inner.x, y)
                .anchor(0., 0.)
                .no_baseline()
                .size(0.26)
                .max_width(inner.w)
                .color(semi_white(0.6))
                .draw();
            y += 0.044;

            let bh = 0.072;
            let bw = (inner.w - 0.028) / 3.;
            let r0 = Rect::new(inner.x, y, bw, bh);
            let r1 = Rect::new(inner.x + bw + 0.014, y, bw, bh);
            let r2 = Rect::new(inner.x + (bw + 0.014) * 2., y, bw, bh);
            pill(ui, &mut self.btn_reset_pos, t, r0, crate::tr!("重置位置"), semi_white(0.12), WHITE);
            pill(ui, &mut self.btn_zoom_out, t, r1, "－", semi_white(0.12), WHITE);
            pill(ui, &mut self.btn_zoom_in, t, r2, "＋", semi_white(0.12), WHITE);
        }
    }

    fn render_pick(&mut self, ui: &mut Ui, t: f32, panel: Rect) {
        let inner = panel.feather(-0.05);
        ui.text(crate::tr!("选择角色"))
            .pos(inner.x, inner.y)
            .anchor(0., 0.)
            .no_baseline()
            .size(0.36)
            .color(WHITE)
            .draw_using(&prpr::core::BOLD_FONT);

        let top = inner.y + 0.065;
        let n = BUILTINS.len() + 1;
        let avail = inner.bottom() - top;
        let gap = 0.010;
        let row_h = ((avail - gap * (n - 1) as f32) / n as f32).clamp(0.06, 0.13);

        // 缩略图先拷一份，避免和 self.pick_btns 的可变借用打架（SafeTexture 是 Arc）
        let thumbs = self.thumbs.clone();
        for i in 0..n {
            let r = Rect::new(inner.x, top + i as f32 * (row_h + gap), inner.w, row_h);
            let selected = match (i, &self.ch) {
                (0, None) => true,
                (0, Some(_)) => false,
                (_, Some(c)) => c.id == BUILTINS[i - 1].id,
                (_, None) => false,
            };
            self.pick_btns[i].config.radius = 0.014;
            self.pick_btns[i].build(ui, t, r, |ui, path| {
                ui.fill_path(&path, semi_white(if selected { 0.16 } else { 0.05 }));
                ui.stroke_path(&path, 0.0011, semi_white(if selected { 0.34 } else { 0.10 }));
                if i == 0 {
                    ui.text("∅")
                        .pos(r.x + 0.040, r.center().y)
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(row_h * 0.5)
                        .color(semi_white(0.7))
                        .draw();
                    ui.text(crate::tr!("无角色"))
                        .pos(r.x + 0.080, r.center().y)
                        .anchor(0., 0.5)
                        .no_baseline()
                        .size(0.30)
                        .color(WHITE)
                        .max_width(r.w * 0.6)
                        .draw();
                } else {
                    let b = &BUILTINS[i - 1];
                    let tw = row_h * 0.60;
                    let tr = Rect::new(r.x + 0.014, r.center().y - row_h * 0.44, tw, row_h * 0.88);
                    if let Some(tex) = thumbs.get(i - 1) {
                        ui.fill_rect(tr, (**tex, tr, ScaleType::Fit, WHITE));
                    }
                    ui.text(b.name)
                        .pos(tr.right() + 0.022, r.center().y)
                        .anchor(0., 0.5)
                        .no_baseline()
                        .size(0.30)
                        .color(WHITE)
                        .max_width(r.w * 0.5)
                        .draw();
                }
                if selected {
                    ui.text("✓")
                        .pos(r.right() - 0.032, r.center().y)
                        .anchor(1., 0.5)
                        .no_baseline()
                        .size(0.30)
                        .color(WHITE)
                        .draw();
                }
            });
        }
    }
}
