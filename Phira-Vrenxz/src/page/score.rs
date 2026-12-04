//! 查分页：Phigros BEST 30。
//!
//! 版式按 Phigros 自己的调子：黑底、白字、难度四色（EZ 绿 / HD 蓝 / IN 红 / AT 黑），
//! 两列 × 15 行排 30 条成绩。数据链路在 `crate::phiscore`（移植自 phi-plugin）。

use super::{Page, SharedState};
use crate::{phiscore, phiscore::B30};
use anyhow::Result;
use macroquad::prelude::*;
use prpr::{
    core::{BOLD_FONT, PGR_FONT},
    ext::{semi_white, ScaleType, SafeTexture},
    scene::show_message,
    ui::{DRectButton, Ui},
};
use std::{borrow::Cow, sync::mpsc};

const PHI_GOLD: Color = Color::new(1., 0.85, 0.30, 1.);

fn level_color(level: usize) -> Color {
    match level {
        0 => Color::new(0.31, 0.78, 0.35, 1.),
        1 => Color::new(0.06, 0.55, 1.00, 1.),
        2 => Color::new(1.00, 0.05, 0.08, 1.),
        _ => Color::new(0.10, 0.10, 0.12, 1.),
    }
}

enum State {
    Login,
    Loading,
    Done(B30),
    Failed(String),
}

pub struct PhiScorePage {
    token: String,
    global: bool,
    state: State,
    rx: Option<mpsc::Receiver<Result<B30>>>,
    /// 每条成绩的曲绘（和 b30.plays 同序，缺曲绘的为 None）
    thumbs: Vec<Option<SafeTexture>>,
    login_btn: DRectButton,
    field_btn: DRectButton,
    export_btn: DRectButton,
    retry_btn: DRectButton,
    global_btn: DRectButton,
    back_r: Rect,
    started: Option<std::time::Instant>,
    export_pending: bool,
}

impl PhiScorePage {
    pub fn new() -> Self {
        let token = phiscore::load_token();
        let mut this = Self {
            token,
            global: false,
            state: State::Login,
            rx: None,
            thumbs: Vec::new(),
            login_btn: DRectButton::new().with_delta(-0.004),
            field_btn: DRectButton::new().with_delta(-0.003),
            export_btn: DRectButton::new().with_delta(-0.004),
            retry_btn: DRectButton::new().with_delta(-0.004),
            global_btn: DRectButton::new().with_delta(-0.003),
            back_r: Rect::default(),
            started: None,
            export_pending: false,
        };
        if std::env::var_os("PHIRA_FAKE_B30").is_some() {
            // 调试：不联网，伪造一份 b30 只用来核对版式
            let mut plays = Vec::new();
            for (i, s) in phiscore::songs().values().enumerate().take(40) {
                let level = i % 3 + 1;
                if s.diff[level] <= 0. {
                    continue;
                }
                let acc = 0.87 + ((i * 37) % 120) as f32 / 1000.;
                let acc = acc.min(1.);
                plays.push(phiscore::Play {
                    id: s.id.clone(),
                    song: s.song.clone(),
                    level,
                    diff: s.diff[level],
                    score: (acc * 1_000_000.).round() as i32,
                    acc,
                    fc: i % 4 == 0,
                    rating: phiscore::rating_of(acc, s.diff[level]),
                    ill: phiscore::cached_ill(&s.id),
                });
            }
            plays.sort_by(|a, b| b.rating.total_cmp(&a.rating));
            plays.truncate(33);
            let sum: f32 = plays.iter().take(30).map(|p| p.rating * p.rating).sum();
            let mut level_counts = [0usize; 4];
            for p in &plays {
                level_counts[p.level.min(3)] += 1;
            }
            this.state = State::Done(B30 {
                nickname: "调试账号".into(),
                rks: (sum / 30.).sqrt(),
                total: 157,
                level_counts,
                clear: plays.len(),
                fc: plays.iter().filter(|p| p.fc).count(),
                phi: plays.iter().filter(|p| p.score >= 1_000_000).count(),
                plays,
            });
            this.build_thumbs();
            if std::env::var_os("PHIRA_EXPORT_TEST").is_some() {
                this.export_pending = true;
            }
            return this;
        }
        if !this.token.is_empty() {
            this.query();
        }
        this
    }

    /// 成绩到账后把曲绘上传成贴图（必须在主线程，和别的页面一致）
    fn build_thumbs(&mut self) {
        self.thumbs.clear();
        if let State::Done(b) = &self.state {
            for play in &b.plays {
                let tex = play.ill.as_ref().map(|img| {
                    let img = image::DynamicImage::ImageRgba8((**img).clone());
                    SafeTexture::from(img)
                });
                self.thumbs.push(tex);
            }
        }
    }

    fn query(&mut self) {        if self.token.trim().is_empty() {
            show_message("先粘贴 sessionToken").warn();
            return;
        }
        self.rx = Some(phiscore::spawn(self.token.clone(), self.global));
        self.state = State::Loading;
        self.started = Some(std::time::Instant::now());
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(Ok(b30)) => {
                self.rx = None;
                self.state = State::Done(b30);
                self.build_thumbs();
            }
            Ok(Err(err)) => {
                self.rx = None;
                self.state = State::Failed(format!("{err:#}"));
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.state = State::Failed("查询线程断开".into());
            }
        }
    }
}

impl Page for PhiScorePage {
    fn label(&self) -> Cow<'static, str> {
        crate::tr!("查分").into()
    }

    fn update(&mut self, _s: &mut SharedState) -> Result<()> {
        self.poll();

        // 统一走引擎的输入对话框（系统 EDIT + 输入法锚点 + 焦点重试都在里面），
        // 页面上只负责把结果接过来，不再自己养一个隐藏输入框。
        if let Some((id, text)) = prpr::scene::take_input() {
            if id == "phi_token" {
                let t = phiscore::clean_token(&text);
                if !t.is_empty() {
                    self.token = t;
                    phiscore::save_token(&self.token);
                    self.query();
                }
            }
        }
        let _ = prpr::scene::take_input_cancelled();

        // 导出成绩图（纯 CPU 合成，不依赖渲染管线）
        if self.export_pending {
            self.export_pending = false;
            let done = if let State::Done(b) = &self.state { Some(b.clone()) } else { None };
            if let Some(b30) = done {
                match crate::b30image::export(&b30) {
                    Ok(p) => show_message(format!("成绩图已保存：{}", p.display())).ok(),
                    Err(e) => show_message(format!("导出失败：{e:#}")).warn(),
                };
            }
        }
        Ok(())
    }

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        let t = s.t;
        let bk = self.back_r;
        if bk.w > 0.
            && touch.position.x >= bk.x
            && touch.position.x <= bk.right()
            && touch.position.y >= bk.y
            && touch.position.y <= bk.bottom()
        {
            return Ok(false);
        }
        if self.field_btn.touch(touch, t) {
            prpr::scene::request_input(
                "phi_token",
                inputbox::InputBox::new()
                    .title("Phigros sessionToken")
                    .prompt("粘贴 phi-plugin bind 用的那串 token")
                    .default_text(&self.token),
            );
            return Ok(true);
        }
        if self.login_btn.touch(touch, t) {
            if self.token.trim().is_empty() {
                prpr::scene::request_input(
                    "phi_token",
                    inputbox::InputBox::new()
                        .title("Phigros sessionToken")
                        .prompt("先粘贴 sessionToken 再登录")
                        .default_text(&self.token),
                );
            } else {
                phiscore::save_token(&self.token);
                self.query();
            }
            return Ok(true);
        }
        if self.export_btn.touch(touch, t) {
            self.export_pending = true;
            return Ok(true);
        }
        if self.retry_btn.touch(touch, t) {
            self.query();
            return Ok(true);
        }
        if self.global_btn.touch(touch, t) {
            self.global = !self.global;
            return Ok(true);
        }
        Ok(true)
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        // 进出场动画交给主场景的 Fader，和别的页面一致（滑入 + 淡入，返回时滑出）
        s.render_fader(ui, |ui| {
            self.render_body(ui, t);
        });
        Ok(())
    }
}

impl PhiScorePage {
    fn render_body(&mut self, ui: &mut Ui, t: f32) {
        self.back_r = ui.back_rect();
        let top = ui.top;
        ui.fill_rect(Rect::new(-1., -top, 2., 2. * top), Color::new(0.035, 0.036, 0.045, 0.94));
        // 顶部金条，跟成绩图同一个调子
        ui.fill_rect(Rect::new(-1., -top, 2., 0.006), PHI_GOLD);

        let done = if let State::Done(b) = &self.state { Some(b.clone()) } else { None };
        if let Some(b30) = done {
            ui.text(&b30.nickname)
                .pos(-0.90, -top + 0.258)
                .anchor(0., 0.5)
                .size(0.52)
                .color(WHITE)
                .max_width(0.85)
                .draw_using(&BOLD_FONT);
            ui.text("PLAYER")
                .pos(-0.898, -top + 0.300)
                .anchor(0., 0.5)
                .size(0.19)
                .color(semi_white(0.36))
                .draw();
            ui.text(format!("{:.4}", b30.rks))
                .pos(-0.90, -top + 0.404)
                .anchor(0., 0.5)
                .size(1.06)
                .color(PHI_GOLD)
                .draw_using(&PGR_FONT);
            ui.text("RANKING SCORE")
                .pos(-0.888, -top + 0.448)
                .anchor(0., 0.5)
                .size(0.19)
                .color(semi_white(0.44))
                .draw();

            // 右上：难度分布 + 通关/FC/PHI
            for i in 0..4usize {
                let cx = 0.30 + i as f32 * 0.155;
                ui.fill_rect(Rect::new(cx, -top + 0.322, 0.056, 0.030), level_color(i));
                ui.text(phiscore::level_name(i))
                    .pos(cx + 0.028, -top + 0.337)
                    .anchor(0.5, 0.5)
                    .size(0.18)
                    .draw_using(&BOLD_FONT);
                ui.text(format!("{}", b30.level_counts[i]))
                    .pos(cx + 0.066, -top + 0.338)
                    .anchor(0., 0.5)
                    .size(0.24)
                    .color(semi_white(0.82))
                    .draw_using(&PGR_FONT);
            }
            let stats = [("通关", b30.clear), ("FC", b30.fc), ("PHI", b30.phi)];
            for (i, (label, v)) in stats.iter().enumerate() {
                let cx = 0.30 + i as f32 * 0.215;
                ui.text(*label)
                    .pos(cx, -top + 0.382)
                    .anchor(0., 0.5)
                    .size(0.20)
                    .color(semi_white(0.40))
                    .draw();
                ui.text(format!("{v}"))
                    .pos(cx + 0.072, -top + 0.382)
                    .anchor(0., 0.5)
                    .size(0.26)
                    .color(semi_white(0.85))
                    .draw_using(&PGR_FONT);
            }

            self.render_list(ui, t, &b30);
            return;
        }

        match &self.state {
            State::Loading => {
                let secs = self.started.map(|s| s.elapsed().as_secs_f32()).unwrap_or(0.);
                ui.text(format!("正在查询云存档… {secs:.1}s"))
                    .pos(0., 0.)
                    .anchor(0.5, 0.5)
                    .size(0.55)
                    .color(semi_white(0.8))
                    .draw();
            }
            State::Failed(msg) => {
                let msg = msg.clone();
                self.render_login(ui, t, Some(msg.as_str()));
            }
            _ => {
                self.render_login(ui, t, None);
            }
        }
    }
}

impl PhiScorePage {
    fn render_login(&mut self, ui: &mut Ui, t: f32, error: Option<&str>) {
        let card = Rect::new(-0.52, -0.20, 1.04, 0.40);
        ui.fill_rect(card, Color::new(0.05, 0.05, 0.06, 0.97));
        ui.fill_rect(Rect::new(card.x, card.y, card.w, 0.006), PHI_GOLD);

        ui.text("登录 Phigros")
            .pos(card.x + 0.045, card.y + 0.062)
            .anchor(0., 0.5)
            .size(0.55)
            .color(WHITE)
            .draw();
        ui.text("粘贴 sessionToken（抓包得到的那串，phi-plugin 的 bind 用的也是它）")
            .pos(card.x + 0.045, card.y + 0.115)
            .anchor(0., 0.5)
            .size(0.29)
            .color(semi_white(0.5))
            .max_width(card.w - 0.09)
            .draw();

        // 输入框：点开系统输入对话框，文字/选区/输入法都由系统 EDIT 处理
        let fld = Rect::new(card.x + 0.045, card.y + 0.150, card.w - 0.30, 0.080);
        self.field_btn.build(ui, t, fld, |ui, path| {
            ui.fill_path(&path, Color::new(0.09, 0.09, 0.11, 1.));
            ui.fill_rect(Rect::new(fld.x, fld.bottom() - 0.004, fld.w, 0.004), semi_white(0.35));
            let (label, color) = if self.token.is_empty() {
                ("点这里粘贴 sessionToken".to_string(), semi_white(0.32))
            } else {
                let head: String = self.token.chars().take(6).collect();
                (format!("{head}•••••••• 已填入 {} 位 · 点此修改", self.token.len()), WHITE)
            };
            ui.scissor(fld, |ui| {
                ui.text(label)
                    .pos(fld.x + 0.018, fld.center().y)
                    .anchor(0., 0.5)
                    .size(0.38)
                    .color(color)
                    .max_width(fld.w - 0.036)
                    .draw();
            });
        });

        // 登录按钮
        let br = Rect::new(card.right() - 0.235, card.y + 0.150, 0.19, 0.080);
        self.login_btn.build(ui, t, br, |ui, path| {
            ui.fill_path(&path, Color::new(0.93, 0.93, 0.94, 1.));
            ui.text("登录")
                .pos(br.center().x, br.center().y)
                .anchor(0.5, 0.5)
                .size(0.47)
                .color(BLACK)
                .draw();
        });

        // 国服 / 国际服
        let gr = Rect::new(card.x + 0.045, card.y + 0.262, 0.24, 0.068);
        self.global_btn.build(ui, t, gr, |ui, path| {
            ui.fill_path(&path, if self.global { Color::new(0.06, 0.55, 1.0, 1.) } else { Color::new(0.13, 0.13, 0.15, 1.) });
            ui.text(if self.global { "国际服" } else { "国服" })
                .pos(gr.center().x, gr.center().y)
                .anchor(0.5, 0.5)
                .size(0.37)
                .color(WHITE)
                .draw();
        });
        ui.text("点一下切服务器")
            .pos(gr.right() + 0.03, gr.center().y)
            .anchor(0., 0.5)
            .size(0.27)
            .color(semi_white(0.4))
            .draw();

        if let Some(err) = error {
            ui.text(err)
                .pos(card.x + 0.045, card.bottom() - 0.032)
                .anchor(0., 0.5)
                .size(0.28)
                .color(Color::new(1., 0.42, 0.42, 1.))
                .max_width(card.w - 0.09)
                .draw();
        }
    }

    fn render_list(&mut self, ui: &mut Ui, t: f32, b30: &B30) {
        let top = ui.top;
        let list_top = -top + 0.492;
        let list_bottom = top - 0.076;
        let rows = 15usize;
        let gap = 0.008f32;
        let row_h = (list_bottom - list_top - gap * (rows - 1) as f32) / rows as f32;
        let col_w = 0.94f32;

        for (n, play) in b30.plays.iter().enumerate().take(rows * 2) {
            let col = n / rows;
            let row = n % rows;
            let x = if col == 0 { -0.96 } else { 0.02 };
            let y = list_top + row as f32 * (row_h + gap);
            let r = Rect::new(x, y, col_w, row_h);
            let cy = r.center().y;
            let lc = level_color(play.level);

            ui.fill_rect(r, Color::new(1., 1., 1., 0.035));
            ui.fill_rect(Rect::new(x, y, 0.004, row_h), lc);

            // 曲绘缩略图（缺图就用难度色压一层）
            let th = (row_h * 0.80).min(0.052);
            let tr = Rect::new(x + 0.008, cy - th / 2., th, th);
            match self.thumbs.get(n).and_then(|t| t.as_ref()) {
                Some(tex) => ui.fill_rect(tr, (**tex, tr, ScaleType::CropCenter)),
                None => ui.fill_rect(tr, Color::new(lc.r * 0.30, lc.g * 0.30, lc.b * 0.30, 1.)),
            }

            // 评级字母：和成绩图同一套档位
            let (rank, rank_c) = match play.score {
                s if s >= 1_000_000 => ("PHI", PHI_GOLD),
                s if s >= 960_000 => ("V", WHITE),
                s if s >= 920_000 => ("S", WHITE),
                s if s >= 880_000 => ("A", semi_white(0.92)),
                s if s >= 820_000 => ("B", semi_white(0.78)),
                s if s >= 700_000 => ("C", semi_white(0.62)),
                _ => ("F", semi_white(0.55)),
            };
            ui.text(rank)
                .pos(tr.right() + 0.008, cy)
                .anchor(0., 0.5)
                .size(if rank == "PHI" { 0.26 } else { 0.38 })
                .color(rank_c)
                .draw_using(&BOLD_FONT);

            ui.text(&play.song)
                .pos(x + 0.115, cy)
                .anchor(0., 0.5)
                .size(0.32)
                .color(WHITE)
                .max_width(0.240)
                .draw_using(&BOLD_FONT);

            let chip = Rect::new(x + 0.362, cy - row_h * 0.30, 0.050, row_h * 0.60);
            ui.fill_rect(chip, lc);
            ui.text(phiscore::level_name(play.level))
                .pos(chip.center().x, chip.center().y)
                .anchor(0.5, 0.5)
                .size(0.21)
                .draw_using(&BOLD_FONT);
            ui.text(format!("{:.1}", play.diff))
                .pos(chip.right() + 0.010, cy)
                .anchor(0., 0.5)
                .size(0.26)
                .color(semi_white(0.82))
                .draw_using(&PGR_FONT);

            let score_color = if play.score >= 1_000_000 {
                PHI_GOLD
            } else if play.fc {
                Color::new(0.45, 0.78, 1.0, 1.)
            } else {
                WHITE
            };
            ui.text(format!("{}", play.score))
                .pos(x + 0.655, cy)
                .anchor(1., 0.5)
                .size(0.30)
                .color(score_color)
                .draw_using(&PGR_FONT);
            ui.text(format!("{:.2}%", play.acc * 100.))
                .pos(x + 0.812, cy)
                .anchor(1., 0.5)
                .size(0.23)
                .color(semi_white(0.62))
                .draw_using(&PGR_FONT);
            ui.text(format!("{:.2}", play.rating))
                .pos(r.right() - 0.008, cy)
                .anchor(1., 0.5)
                .size(0.30)
                .color(if play.rating >= 14. { PHI_GOLD } else { semi_white(0.92) })
                .draw_using(&PGR_FONT);
        }
        ui.text(format!("共 {} 条成绩 · 来自 Phigros 云存档", b30.total))
            .pos(-0.90, top - 0.022)
            .anchor(0., 0.5)
            .size(0.27)
            .color(semi_white(0.32))
            .draw();

        // 刷新
        let rr = Rect::new(0.42, -top + 0.248, 0.175, 0.058);
        self.retry_btn.build(ui, t, rr, |ui, path| {
            ui.fill_path(&path, Color::new(0.16, 0.16, 0.18, 1.));
            ui.text("刷新")
                .pos(rr.center().x, rr.center().y)
                .anchor(0.5, 0.5)
                .size(0.24)
                .color(WHITE)
                .draw();
        });

        // 导出成绩图
        let er = Rect::new(0.615, -top + 0.248, 0.295, 0.058);
        self.export_btn.build(ui, t, er, |ui, path| {
            ui.fill_path(&path, Color::new(0.93, 0.93, 0.94, 1.));
            ui.text("导出成绩图")
                .pos(er.center().x, er.center().y)
                .anchor(0.5, 0.5)
                .size(0.24)
                .color(BLACK)
                .draw();
        });
    }
}
