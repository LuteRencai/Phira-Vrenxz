//! 小游戏 1：节拍点击
//!
//! 主页「小游戏」→ 游戏选择页 → 节拍点击。屏幕中央是个直角括号围成的判定框，
//! 方块从四周往中心收，在贴到框上的那一下点屏幕（或空格）判定：
//! Perfect / Good / Miss。一局 45 秒，结束后给分数、最大连击、准确率和评级。
//!
//! 没引新贴图：判定框、音符都是几何形状，底板直接铺主页那块穹顶（`splash_ui::Backdrop`）。

use super::{NextPage, Page, SharedState};
use anyhow::Result;
use macroquad::prelude::*;
use prpr::{
    core::BOLD_FONT,
    ext::{semi_black, semi_white, RectExt},
    ui::{DRectButton, Ui},
};
use std::{
    borrow::Cow,
    sync::atomic::{AtomicU32, Ordering},
};

const BPM: f32 = 152.;
const BEAT: f32 = 60. / BPM;
/// 一局时长
const DURATION: f32 = 45.;
/// 音符从出现到命中点的时间
const APPROACH: f32 = 1.15;
/// 出生半径 / 判定半径
const R_OUT: f32 = 0.60;
const R_IN: f32 = 0.175;
/// 判定窗口（按进度 p，1.0 正好贴着判定框）
const PERFECT_P: f32 = 0.07;
const GOOD_P: f32 = 0.16;

static BEST: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Intro,
    Playing,
    Result,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Judge {
    Perfect,
    Good,
    Miss,
}

impl Judge {
    fn color(self) -> Color {
        match self {
            Judge::Perfect => Color::new(0.62, 0.88, 1., 1.),
            Judge::Good => Color::new(0.82, 0.95, 0.7, 1.),
            Judge::Miss => Color::new(0.92, 0.52, 0.55, 1.),
        }
    }

    fn text(self) -> &'static str {
        match self {
            Judge::Perfect => "PERFECT",
            Judge::Good => "GOOD",
            Judge::Miss => "MISS",
        }
    }
}

struct Note {
    angle: f32,
    hit_at: f32,
    judged: Option<Judge>,
    /// 命中后的扩散特效进度（1 → 0）
    fx: f32,
}

pub struct BeatTapPage {
    phase: Phase,
    notes: Vec<Note>,
    elapsed: f32,
    last: f32,
    total: usize,

    score: u32,
    combo: u32,
    max_combo: u32,
    perfect: u32,
    good: u32,
    miss: u32,

    judge: Option<Judge>,
    judge_t: f32,

    backdrop: crate::splash_ui::Backdrop,
    btn_start: DRectButton,
    btn_retry: DRectButton,
    btn_back: DRectButton,
    next: Option<NextPage>,
    /// 左上角返回键的位置（每帧记下来，touch 里让开它，否则点不到返回）
    back_r: Rect,
}

/// 固定的节奏型：主拍 + 偶发八分，间隔上偶尔拉开一拍做呼吸；
/// 角度用黄金角散开，不会一直挤在同一侧。
fn build_schedule() -> Vec<Note> {
    let mut out: Vec<Note> = Vec::new();
    let mut beat = 2.0_f32;
    let mut seed = 0x2f6e_2b1u32;
    while beat * BEAT < DURATION - 1.0 {
        let push = |out: &mut Vec<Note>, beat: f32| {
            let idx = out.len() as f32;
            out.push(Note {
                angle: idx * 2.399_963_2,
                hit_at: beat * BEAT,
                judged: None,
                fx: 0.,
            });
        };
        push(&mut out, beat);
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let r = (seed >> 16) % 100;
        if r < 34 {
            push(&mut out, beat + 0.5);
        }
        beat += if r > 86 { 2. } else { 1. };
    }
    out
}

impl BeatTapPage {
    pub fn new() -> Self {
        Self {
            phase: Phase::Intro,
            notes: Vec::new(),
            elapsed: 0.,
            last: f32::NAN,
            total: 0,
            score: 0,
            combo: 0,
            max_combo: 0,
            perfect: 0,
            good: 0,
            miss: 0,
            judge: None,
            judge_t: 0.,
            backdrop: crate::splash_ui::Backdrop::new(),
            btn_start: DRectButton::new().with_delta(-0.008),
            btn_retry: DRectButton::new().with_delta(-0.008),
            btn_back: DRectButton::new().with_delta(-0.008),
            next: None,
            back_r: Rect::default(),
        }
    }

    fn restart(&mut self) {
        self.notes = build_schedule();
        self.total = self.notes.len();
        self.elapsed = 0.;
        self.score = 0;
        self.combo = 0;
        self.max_combo = 0;
        self.perfect = 0;
        self.good = 0;
        self.miss = 0;
        self.judge = None;
        self.judge_t = 0.;
        self.phase = Phase::Playing;
    }

    fn progress(n: &Note, elapsed: f32) -> f32 {
        1. - (n.hit_at - elapsed) / APPROACH
    }

    fn hit(&mut self) {
        if self.phase != Phase::Playing {
            return;
        }
        // 挑最接近判定点、还没判过的那个
        let mut best: Option<(usize, f32)> = None;
        for (i, n) in self.notes.iter().enumerate() {
            if n.judged.is_some() {
                continue;
            }
            let p = Self::progress(n, self.elapsed);
            if p < -0.25 || p > 1. + GOOD_P {
                continue;
            }
            let d = (p - 1.).abs();
            if best.map(|(_, bd)| d < bd).unwrap_or(true) {
                best = Some((i, d));
            }
        }
        let Some((i, d)) = best else { return };
        let judge = if d <= PERFECT_P {
            Judge::Perfect
        } else if d <= GOOD_P {
            Judge::Good
        } else {
            return;
        };
        self.apply(i, judge);
    }

    fn apply(&mut self, i: usize, judge: Judge) {
        let n = &mut self.notes[i];
        n.judged = Some(judge);
        n.fx = 1.;
        match judge {
            Judge::Perfect => {
                self.perfect += 1;
                self.combo += 1;
                self.score += 300 + (self.combo.min(60) - 1) * 2;
            }
            Judge::Good => {
                self.good += 1;
                self.combo += 1;
                self.score += 100 + self.combo.min(60) - 1;
            }
            Judge::Miss => {
                self.miss += 1;
                self.combo = 0;
            }
        }
        self.max_combo = self.max_combo.max(self.combo);
        self.judge = Some(judge);
        self.judge_t = 0.;
    }

    fn finish(&mut self) {
        self.phase = Phase::Result;
        if self.score > BEST.load(Ordering::Relaxed) {
            BEST.store(self.score, Ordering::Relaxed);
        }
    }

    fn accuracy(&self) -> f32 {
        if self.total == 0 {
            return 0.;
        }
        (self.perfect as f32 + self.good as f32 * 0.6) / self.total as f32
    }

    fn grade(&self) -> &'static str {
        let a = self.accuracy();
        if a >= 0.98 {
            "S"
        } else if a >= 0.9 {
            "A"
        } else if a >= 0.75 {
            "B"
        } else {
            "C"
        }
    }

    /// 四个直角括号拼成的判定框（角点落在 center±r 上，两臂朝框内）
    fn draw_frame(ui: &mut Ui, center: Vec2, r: f32, color: Color) {
        let arm = 0.075;
        let th = 0.0055;
        for (sx, sy) in [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)] {
            let px = center.x + r * sx;
            let py = center.y + r * sy;
            // 横臂：往框内延伸
            let hx = if sx > 0. { px - arm } else { px };
            ui.fill_path(&Rect::new(hx, py - th * 0.5, arm, th).rounded(th * 0.5), color);
            // 竖臂：往框内延伸
            let vy = if sy > 0. { py - arm } else { py };
            ui.fill_path(&Rect::new(px - th * 0.5, vy, th, arm).rounded(th * 0.5), color);
        }
    }
}

impl Page for BeatTapPage {
    fn label(&self) -> Cow<'static, str> {
        // 标题自己在页面里画
        "".into()
    }

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        let now = s.rt;
        if self.last.is_nan() {
            self.last = now;
        }
        let dt = (now - self.last).clamp(0., 0.1);
        self.last = now;
        self.judge_t += dt;

        // 调试：自动开局 + 自动敲准，用来截图看进行中的版式
        if std::env::var_os("PHIRA_MINIGAME_AUTO").is_some() {
            if self.phase == Phase::Intro {
                self.restart();
            } else if self.phase == Phase::Playing {
                let due: Vec<usize> = self
                    .notes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.judged.is_none() && Self::progress(n, self.elapsed) >= 0.985)
                    .map(|(i, _)| i)
                    .collect();
                for i in due {
                    self.apply(i, Judge::Perfect);
                }
            }
        }

        match self.phase {
            Phase::Intro => {
                if is_key_pressed(KeyCode::Space) || is_key_pressed(KeyCode::Enter) {
                    self.restart();
                }
            }
            Phase::Playing => {
                self.elapsed += dt;
                let miss_line = 1. + GOOD_P + 0.02;
                let missed: Vec<usize> = self
                    .notes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| {
                        n.judged.is_none() && Self::progress(n, self.elapsed) > miss_line
                    })
                    .map(|(i, _)| i)
                    .collect();
                for i in missed {
                    self.apply(i, Judge::Miss);
                }
                for n in &mut self.notes {
                    n.fx = (n.fx - dt * 3.).max(0.);
                }
                if is_key_pressed(KeyCode::Space) || is_key_pressed(KeyCode::Enter) {
                    self.hit();
                }
                if self.elapsed >= DURATION {
                    self.finish();
                }
            }
            Phase::Result => {
                if is_key_pressed(KeyCode::Space) || is_key_pressed(KeyCode::Enter) {
                    self.restart();
                }
            }
        }
        Ok(())
    }

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        let t = s.t;
        // 左上角返回键交给 MainScene 处理（它会先问页面，页面吞掉就点不动了）
        let bk = self.back_r;
        if touch.position.x >= bk.x
            && touch.position.x <= bk.right()
            && touch.position.y >= bk.y
            && touch.position.y <= bk.bottom()
        {
            return Ok(false);
        }
        match self.phase {
            Phase::Intro => {
                if touch.phase == TouchPhase::Started {
                    self.restart();
                }
                // 不吞事件：返回键、以及后续 Ended 都还要用
                Ok(false)
            }
            Phase::Playing => {
                if touch.phase == TouchPhase::Started {
                    self.hit();
                }
                Ok(false)
            }
            Phase::Result => {
                // 按钮在 Ended（抬手且在按钮内）才触发，必须把所有 phase 都喂进去
                if self.btn_retry.touch(touch, t) {
                    self.restart();
                    return Ok(true);
                }
                if self.btn_back.touch(touch, t) {
                    self.next = Some(NextPage::Pop);
                    return Ok(true);
                }
                Ok(false)
            }
        }
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        self.back_r = ui.back_rect();
        let art = crate::splash_ui::key_art();
        self.backdrop.draw(
            ui,
            art.as_ref(),
            macroquad::time::get_time() as f32,
            1.0,
        );

        let center = Vec2::new(0., -0.02);
        let top = -ui.top;

        // 整屏压暗：曲绘太花，音符和线在亮处会糊掉，压一层暗幕比垫黑板干净
        ui.fill_rect(
            Rect::new(-1., top, 2., 2. * ui.top),
            Color::new(0.02, 0.025, 0.03, 0.72),
        );

        // 标题：让开左上角的返回键 + 页面名标签，垫一块小黑板保证亮处也读得清
        {
            let mut txt = ui
                .text("节拍点击")
                .pos(-0.5, top + 0.1)
                .anchor(0., 0.5)
                .size(0.52)
                .color(WHITE)
                .no_baseline();
            let r = txt.measure();
            let plate = Rect::new(r.x - 0.014, r.y - 0.008, r.w + 0.028, r.h + 0.016);
            txt.ui.fill_path(&plate.rounded(0.012), semi_black(0.42));
            txt.draw_using(&BOLD_FONT);
        }

        match self.phase {
            Phase::Intro => {
                Self::draw_frame(ui, center, R_IN, semi_white(0.42));
                ui.text("点屏幕 或 空格 判定")
                    .pos(center.x, top + 0.22)
                    .anchor(0.5, 0.5)
                    .size(0.42)
                    .color(semi_white(0.9))
                    .draw();
                ui.text("方块贴到判定框的那一下点下去")
                    .pos(center.x, top + 0.3)
                    .anchor(0.5, 0.5)
                    .size(0.3)
                    .color(semi_white(0.68))
                    .draw();
                ui.text("一局 45 秒 · 连击越高分越高")
                    .pos(center.x, top + 0.37)
                    .anchor(0.5, 0.5)
                    .size(0.26)
                    .color(semi_white(0.5))
                    .draw();
                let best = BEST.load(Ordering::Relaxed);
                if best > 0 {
                    ui.text(format!("本次最佳 {best}"))
                        .pos(center.x, center.y + R_IN + 0.12)
                        .anchor(0.5, 0.5)
                        .size(0.28)
                        .color(semi_white(0.6))
                        .draw();
                }
                let r = Rect::new(center.x - 0.3, ui.top - 0.24, 0.6, 0.12);
                self.btn_start.render_text(ui, r, t, "开始", 0.52, true);
            }
            Phase::Playing => {
                // 判定框
                Self::draw_frame(ui, center, R_IN, semi_white(0.75));
                Self::draw_frame(ui, center, R_IN - 0.022, semi_white(0.14));

                // 音符
                for n in &self.notes {
                    if n.judged.is_some() {
                        continue;
                    }
                    let p = Self::progress(n, self.elapsed);
                    if !(-0.05..=1. + GOOD_P + 0.06).contains(&p) {
                        continue;
                    }
                    let r = R_OUT + (R_IN - R_OUT) * p;
                    let pos = Vec2::new(
                        center.x + n.angle.cos() * r,
                        center.y + n.angle.sin() * r,
                    );
                    let sz = 0.05 * (1. - 0.28 * p.clamp(0., 1.));
                    let color = if p > 1. { semi_white(0.6) } else { WHITE };
                    ui.fill_path(
                        &Rect::new(pos.x - sz * 0.5, pos.y - sz * 0.5, sz, sz).rounded(sz * 0.3),
                        color,
                    );
                }

                // 命中扩散
                for n in &self.notes {
                    if n.fx <= 0. {
                        continue;
                    }
                    let r = R_IN + (1. - n.fx) * 0.085;
                    let jc = n.judged.unwrap_or(Judge::Miss).color();
                    Self::draw_frame(
                        ui,
                        center,
                        r,
                        Color::new(jc.r, jc.g, jc.b, n.fx * 0.5),
                    );
                }

                // 分数 / 剩余时间 / 进度条（都在标题右侧与右上角，让开返回键）
                ui.text(format!("{}", self.score))
                    .pos(-0.02, top + 0.13)
                    .anchor(0., 1.)
                    .size(0.5)
                    .color(WHITE)
                    .no_baseline()
                    .draw_using(&BOLD_FONT);
                let left = (DURATION - self.elapsed).max(0.);
                ui.text(format!("{:.0}s", left.ceil()))
                    .pos(0.98, top + 0.125)
                    .anchor(1., 1.)
                    .size(0.4)
                    .color(semi_white(0.65))
                    .no_baseline()
                    .draw();
                let bar = Rect::new(-0.5, top + 0.155, 1.4, 0.007);
                ui.fill_path(&bar.rounded(0.004), semi_white(0.1));
                let w = 1.4 * (self.elapsed / DURATION).clamp(0., 1.);
                ui.fill_path(
                    &Rect::new(-0.5, top + 0.155, w, 0.007).rounded(0.004),
                    semi_white(0.6),
                );

                // 连击
                if self.combo > 1 {
                    ui.text(format!("{}", self.combo))
                        .pos(center.x, center.y + R_IN + 0.22)
                        .anchor(0.5, 0.5)
                        .size(0.62)
                        .color(semi_white(0.92))
                        .no_baseline()
                        .draw_using(&BOLD_FONT);
                    ui.text("COMBO")
                        .pos(center.x, center.y + R_IN + 0.29)
                        .anchor(0.5, 0.5)
                        .size(0.22)
                        .color(semi_white(0.5))
                        .draw();
                }

                // 判定文字
                if let Some(j) = self.judge {
                    let a = (1. - self.judge_t * 1.7).clamp(0., 1.);
                    if a > 0.01 && j != Judge::Miss {
                        ui.text(j.text())
                            .pos(center.x, center.y - 0.03)
                            .anchor(0.5, 0.5)
                            .size(0.3)
                            .color(Color::new(
                                j.color().r,
                                j.color().g,
                                j.color().b,
                                a,
                            ))
                            .draw();
                    }
                }
            }
            Phase::Result => {
                let card = Rect::new(-0.42, -0.34, 0.84, 0.62);
                ui.fill_path(&card.rounded(0.03), semi_black(0.78));
                ui.fill_path(
                    &Rect::new(card.x, card.y, 0.012, card.h).rounded(0.006),
                    WHITE,
                );

                ui.text("结算")
                    .pos(card.x + 0.055, card.y + 0.075)
                    .anchor(0., 0.5)
                    .size(0.42)
                    .color(semi_white(0.55))
                    .no_baseline()
                    .draw();
                ui.text(format!("{}", self.score))
                    .pos(card.x + 0.055, card.y + 0.21)
                    .anchor(0., 0.5)
                    .size(1.05)
                    .color(WHITE)
                    .no_baseline()
                    .draw_using(&BOLD_FONT);
                ui.text(self.grade())
                    .pos(card.right() - 0.06, card.y + 0.21)
                    .anchor(1., 0.5)
                    .size(1.2)
                    .color(semi_white(0.9))
                    .no_baseline()
                    .draw_using(&BOLD_FONT);

                let mut y = card.y + 0.345;
                for (k, v) in [
                    ("最大连击", format!("{}", self.max_combo)),
                    ("准确率", format!("{:.2}%", self.accuracy() * 100.)),
                    (
                        "判定",
                        format!("P {} / G {} / M {}", self.perfect, self.good, self.miss),
                    ),
                ] {
                    ui.text(k)
                        .pos(card.x + 0.055, y)
                        .anchor(0., 0.5)
                        .size(0.3)
                        .color(semi_white(0.5))
                        .draw();
                    ui.text(v)
                        .pos(card.right() - 0.06, y)
                        .anchor(1., 0.5)
                        .size(0.32)
                        .color(semi_white(0.92))
                        .draw();
                    y += 0.065;
                }

                let bw = 0.26;
                let gap = 0.03;
                let by = card.bottom() - 0.105;
                let r1 = Rect::new(card.center().x - bw - gap * 0.5, by, bw, 0.11);
                let r2 = Rect::new(card.center().x + gap * 0.5, by, bw, 0.11);
                self.btn_retry.render_text(ui, r1, t, "再来一局", 0.4, true);
                self.btn_back.render_text(ui, r2, t, "返回", 0.4, false);
            }
        }

        Ok(())
    }

    fn next_page(&mut self) -> NextPage {
        self.next.take().unwrap_or_default()
    }

    fn on_back_pressed(&mut self, _s: &mut SharedState) -> bool {
        match self.phase {
            Phase::Playing => {
                self.phase = Phase::Result;
                if self.score > BEST.load(Ordering::Relaxed) {
                    BEST.store(self.score, Ordering::Relaxed);
                }
                true
            }
            _ => false,
        }
    }
}

