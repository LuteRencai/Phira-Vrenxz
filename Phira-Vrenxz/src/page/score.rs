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
    ext::{semi_white, RectExt, ScaleType, SafeTexture},
    scene::show_message,
    ui::{DRectButton, Ui},
};
use std::{borrow::Cow, sync::mpsc};

const PHI_GOLD: Color = Color::new(1., 0.85, 0.30, 1.);

/// 排行榜分榜：（按钮名，服务端 mode 键）。
/// normal 是原来那个总榜，只认普通触屏游玩；键盘和 HP 各自独立，
/// rks 也各算各的，不会串到总力上。
const BOARD_MODES: [(&str, &str); 7] = [
    ("普通", "normal"),
    ("键盘", "keyboard"),
    ("1HP", "hp1"),
    ("20HP", "hp20"),
    ("50HP", "hp50"),
    ("100HP", "hp100"),
    ("200HP", "hp200"),
];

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

/// 查哪个服的成绩：Phigros 云存档 / Phira 官方 API / PV服排行榜
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Mine,
    Phigros,
    Phira,
    Board,
}

pub struct PhiScorePage {
    source: Source,
    token: String,
    global: bool,
    /// Phira 查的用户（ID 或用户名）
    phira_user: String,
    state: State,
    rx: Option<mpsc::Receiver<Result<B30>>>,
    /// 每条成绩的曲绘（和 b30.plays 同序，缺曲绘的为 None）
    thumbs: Vec<Option<SafeTexture>>,
    login_btn: DRectButton,
    field_btn: DRectButton,
    export_btn: DRectButton,
    retry_btn: DRectButton,
    /// 结果页右下角的「切换查询用户」
    switch_btn: DRectButton,
    global_btn: DRectButton,
    tab_phi_btn: DRectButton,
    tab_phira_btn: DRectButton,
    tab_board_btn: DRectButton,
    tab_mine_btn: DRectButton,
    /// 自己服务器的成绩（rks 以它为准）
    mine_rx: Option<mpsc::Receiver<Result<crate::board::MyB30>>>,
    /// 排行榜：异步结果 / 错误 / 是否在拉
    board_rx: Option<mpsc::Receiver<Result<Vec<crate::board::BoardRow>>>>,
    board_rows: Vec<crate::board::BoardRow>,
    board_err: Option<String>,
    board_loading: bool,
    /// 当前看的榜（BOARD_MODES 下标）
    board_mode: usize,
    mode_btns: [DRectButton; 7],
    back_r: Rect,
    started: Option<std::time::Instant>,
    export_pending: bool,
}

impl PhiScorePage {
    pub fn new() -> Self {
        let token = phiscore::load_token();
        let phira_user = crate::phirascore::load_user();
        let mut this = Self {
            source: Source::Mine,
            token,
            global: false,
            phira_user,
            state: State::Login,
            rx: None,
            thumbs: Vec::new(),
            login_btn: DRectButton::new().with_delta(-0.004),
            field_btn: DRectButton::new().with_delta(-0.003),
            export_btn: DRectButton::new().with_delta(-0.004),
            retry_btn: DRectButton::new().with_delta(-0.004),
            switch_btn: DRectButton::new().with_delta(-0.004),
            global_btn: DRectButton::new().with_delta(-0.003),
            tab_phi_btn: DRectButton::new().with_delta(-0.003),
            tab_phira_btn: DRectButton::new().with_delta(-0.003),
            tab_board_btn: DRectButton::new().with_delta(-0.003),
            tab_mine_btn: DRectButton::new().with_delta(-0.003),
            mine_rx: None,
            board_rx: None,
            board_rows: Vec::new(),
            board_err: None,
            board_loading: false,
            board_mode: 0,
            mode_btns: std::array::from_fn(|_| DRectButton::new().with_delta(-0.003)),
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
                phira: false,
                plays,
            });
            this.build_thumbs();
            if std::env::var_os("PHIRA_EXPORT_TEST").is_some() {
                this.export_pending = true;
            }
            return this;
        }
        // 调试/直达：`PHIRA_SOURCE=mine|phira|board` 直接落在对应那一栏
        if let Ok(v) = std::env::var("PHIRA_SOURCE") {
            if v.eq_ignore_ascii_case("phira") {
                this.source = Source::Phira;
            } else if v.eq_ignore_ascii_case("board") {
                this.source = Source::Board;
            } else if v.eq_ignore_ascii_case("mine") {
                this.source = Source::Mine;
            }
        }
        if this.has_credential() {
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

    fn has_credential(&self) -> bool {
        match self.source {
            Source::Mine => crate::client::CLIENT_TOKEN
                .load()
                .as_ref()
                .clone()
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false),
            Source::Phigros => !self.token.trim().is_empty(),
            Source::Phira => !self.phira_user.trim().is_empty(),
            Source::Board => true,
        }
    }

    /// 统一走引擎输入对话框：
    /// 填了新的 `phi_user`（Phira）或 `phi_token`（Phigros）后由 `update()` 接着查
    fn ask_credential(&self) {
        match self.source {
            Source::Phigros => prpr::scene::request_input(
                "phi_token",
                inputbox::InputBox::new()
                    .title("Phigros sessionToken")
                    .prompt("粘贴 phi-plugin bind 用的那串 token")
                    .default_text(&self.token),
            ),
            Source::Phira => prpr::scene::request_input(
                "phira_user",
                inputbox::InputBox::new()
                    .title("Phira 用户 ID / 用户名")
                    .prompt("填数字 ID 最准，也可以填用户名")
                    .default_text(&self.phira_user),
            ),
            Source::Board => {}
            Source::Mine => {}
        }
    }

    /// 切换数据源：丢掉上一份结果，有凭据就立刻重查
    fn switch_source(&mut self, source: Source) {
        if self.source == source {
            return;
        }
        self.source = source;
        self.rx = None;
        self.thumbs.clear();
        self.state = State::Login;
        if self.has_credential() {
            self.query();
        }
    }

    fn query(&mut self) {
        match self.source {
            Source::Mine => {
                let token = crate::client::CLIENT_TOKEN
                    .load()
                    .as_ref()
                    .clone()
                    .unwrap_or_default();
                if token.trim().is_empty() {
                    show_message("先在登录页登录本地账号").warn();
                    self.state = State::Login;
                    return;
                }
                self.mine_rx = Some(crate::board::spawn_mine(token));
            }
            Source::Phigros => {
                if self.token.trim().is_empty() {
                    show_message("先粘贴 sessionToken").warn();
                    return;
                }
                self.rx = Some(phiscore::spawn(self.token.clone(), self.global));
            }
            Source::Phira => {
                if self.phira_user.trim().is_empty() {
                    show_message("先填 Phira 用户 ID 或用户名").warn();
                    return;
                }
                self.rx = Some(crate::phirascore::spawn(self.phira_user.clone()));
            }
            Source::Board => {
                self.load_board();
                return;
            }
        }
        self.state = State::Loading;
        self.started = Some(std::time::Instant::now());
    }

    /// 拉当前选中的榜（普通 / 键盘 / HP），换榜时清空旧数据
    fn load_board(&mut self) {
        self.board_rx = Some(crate::board::spawn(BOARD_MODES[self.board_mode].1));
        self.board_rows.clear();
        self.board_err = None;
        self.board_loading = true;
        self.started = Some(std::time::Instant::now());
    }

    fn poll(&mut self) {
        // 排行榜单独一条 channel
        if let Some(rx) = &self.board_rx {
            match rx.try_recv() {
                Ok(Ok(rows)) => {
                    self.board_rx = None;
                    self.board_loading = false;
                    self.board_rows = rows;
                }
                Ok(Err(err)) => {
                    self.board_rx = None;
                    self.board_loading = false;
                    self.board_err = Some(format!("{err:#}"));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.board_rx = None;
                    self.board_loading = false;
                    self.board_err = Some("查询线程断开".into());
                }
            }
        }
        // 自己服务器的成绩
        if let Some(rx) = &self.mine_rx {
            match rx.try_recv() {
                Ok(Ok(m)) => {
                    self.mine_rx = None;
                    self.state = State::Done(Self::mine_to_b30(m));
                    self.build_thumbs();
                }
                Ok(Err(err)) => {
                    self.mine_rx = None;
                    self.state = State::Failed(format!("{err:#}"));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.mine_rx = None;
                    self.state = State::Failed("查询线程断开".into());
                }
            }
        }
        let Some(rx) = &self.rx else { return };        match rx.try_recv() {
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
            } else if id == "phira_user" {
                let t = crate::phirascore::clean_query(&text);
                if !t.is_empty() {
                    self.phira_user = t;
                    crate::phirascore::save_user(&self.phira_user);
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
                    Ok(p) => {
                        // 安卓直接进相册、iOS 弹系统分享窗，桌面端文件就落在 data/ 里
                        if let Err(e) = crate::share::deliver_image(&p) {
                            show_message(format!("成绩图已生成，但交给系统失败：{e:#}")).warn();
                        } else if cfg!(target_os = "android") {
                            show_message("成绩图已保存到相册（Pictures/Phira-Vrenxz）").ok();
                        } else if cfg!(target_os = "ios") {
                            show_message("成绩图已生成，选个地方分享吧").ok();
                        } else {
                            show_message(format!("成绩图已保存：{}", p.display())).ok();
                        }
                    }
                    Err(e) => {
                        show_message(format!("导出失败：{e:#}")).warn();
                    }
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
        if self.tab_mine_btn.touch(touch, t) {
            self.switch_source(Source::Mine);
            return Ok(true);
        }
        if self.tab_phi_btn.touch(touch, t) {
            self.switch_source(Source::Phigros);
            return Ok(true);
        }
        if self.tab_phira_btn.touch(touch, t) {
            self.switch_source(Source::Phira);
            return Ok(true);
        }
        if self.tab_board_btn.touch(touch, t) {
            self.switch_source(Source::Board);
            return Ok(true);
        }
        // 排行榜只需要返回和两个 tab，其余按钮不参与
        if self.source == Source::Board {
            for i in 0..BOARD_MODES.len() {
                if self.mode_btns[i].touch(touch, t) {
                    if self.board_mode != i {
                        self.board_mode = i;
                        self.load_board();
                    }
                    return Ok(true);
                }
            }
            return Ok(true);
        }
        if self.field_btn.touch(touch, t) {
            self.ask_credential();
            return Ok(true);
        }
        if self.login_btn.touch(touch, t) {
            if !self.has_credential() {
                self.ask_credential();
            } else {
                match self.source {
                    Source::Phigros => phiscore::save_token(&self.token),
                    Source::Phira => crate::phirascore::save_user(&self.phira_user),
                    Source::Board => {}
                    Source::Mine => {}
                }
                self.query();
            }
            return Ok(true);
        }
        // 成绩都出来了还想换个人查：直接开输入框，填完自动重查
        if self.switch_btn.touch(touch, t) {
            self.ask_credential();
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
        if self.source == Source::Phigros && self.global_btn.touch(touch, t) {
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

        // 数据源切换：Phigros 云存档 / Phira 官方 API / 本地排行榜
        {
            let ty = -top + 0.248;
            let segs: [(Source, Rect, &str); 4] = [
                (Source::Mine, Rect::new(0.045, ty, 0.098, 0.058), "我的"),
                (Source::Board, Rect::new(0.151, ty, 0.112, 0.058), "排行榜"),
                (Source::Phira, Rect::new(0.271, ty, 0.098, 0.058), "Phira"),
                (Source::Phigros, Rect::new(0.377, ty, 0.112, 0.058), "Phigros"),
            ];
            for (src, r, name) in segs {
                let on = self.source == src;
                let btn = match src {
                    Source::Mine => &mut self.tab_mine_btn,
                    Source::Phigros => &mut self.tab_phi_btn,
                    Source::Phira => &mut self.tab_phira_btn,
                    Source::Board => &mut self.tab_board_btn,
                };
                btn.build(ui, t, r, |ui, path| {
                    ui.fill_path(
                        &path,
                        if on {
                            Color::new(0.93, 0.93, 0.94, 1.)
                        } else {
                            Color::new(0.13, 0.13, 0.15, 1.)
                        },
                    );
                    ui.text(name)
                        .pos(r.center().x, r.center().y)
                        .anchor(0.5, 0.5)
                        .size(0.21)
                        .color(if on { BLACK } else { semi_white(0.72) })
                        .draw();
                });
            }
        }

        if self.source == Source::Board {
            self.render_board(ui, t);
            return;
        }

        let done = if let State::Done(b) = &self.state { Some(b.clone()) } else { None };
        if let Some(b30) = done {
            ui.text(&b30.nickname)
                .pos(-0.90, -top + 0.258)
                .anchor(0., 0.5)
                .size(0.52)
                .color(WHITE)
                .max_width(0.80)
                .draw_using(&BOLD_FONT);
            ui.text("PLAYER")
                .pos(-0.898, -top + 0.300)
                .anchor(0., 0.5)
                .size(0.19)
                .color(semi_white(0.36))
                .draw();
            ui.text(format!("{:.4}", b30.rks))
                .pos(-0.90, -top + 0.408)
                .anchor(0., 0.5)
                .size(1.00)
                .color(PHI_GOLD)
                .draw_using(&PGR_FONT);
            ui.text("RANKING SCORE")
                .pos(-0.895, -top + 0.344)
                .anchor(0., 0.5)
                .size(0.175)
                .color(semi_white(0.42))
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
                let what = if self.source == Source::Phira {
                    "正在查 Phira 成绩"
                } else {
                    "正在查询云存档"
                };
                ui.text(format!("{what}… {secs:.1}s"))
                    .pos(0., 0.)
                    .anchor(0.5, 0.5)
                    .size(0.55)
                    .color(semi_white(0.8))
                    .draw();
            }
            State::Failed(msg) => {
                let msg = msg.clone();
                if self.source == Source::Mine {
                    self.render_mine_hint(ui, Some(msg.as_str()));
                } else {
                    self.render_login(ui, t, Some(msg.as_str()));
                }
            }
            _ => {
                if self.source == Source::Mine {
                    self.render_mine_hint(ui, None);
                } else {
                    self.render_login(ui, t, None);
                }
            }
        }
    }
}

impl PhiScorePage {
    /// 「我的」tab 没数据时的说明卡（rks 归PV服，不需要第三方账号）
    fn render_mine_hint(&mut self, ui: &mut Ui, error: Option<&str>) {
        let card = Rect::new(-0.52, -0.13, 1.04, 0.26);
        ui.fill_rect(card, Color::new(0.05, 0.05, 0.06, 0.97));
        ui.fill_rect(Rect::new(card.x, card.y, card.w, 0.006), PHI_GOLD);
        ui.text("我的成绩")
            .pos(card.x + 0.045, card.y + 0.062)
            .anchor(0., 0.5)
            .size(0.52)
            .color(WHITE)
            .draw();
        ui.text("rks 由 Phira-Vrenxz 自己的服务器计算（不是 Phira / Phigros）")
            .pos(card.x + 0.045, card.y + 0.118)
            .anchor(0., 0.5)
            .size(0.28)
            .color(semi_white(0.55))
            .max_width(card.w - 0.09)
            .draw();
        ui.text("先在登录页登录本地账号，再回到这里查询")
            .pos(card.x + 0.045, card.y + 0.160)
            .anchor(0., 0.5)
            .size(0.27)
            .color(semi_white(0.40))
            .max_width(card.w - 0.09)
            .draw();
        if let Some(err) = error {
            ui.text(err)
                .pos(card.x + 0.045, card.bottom() - 0.032)
                .anchor(0., 0.5)
                .size(0.27)
                .color(Color::new(1., 0.42, 0.42, 1.))
                .max_width(card.w - 0.09)
                .draw();
        }
    }

    fn render_login(&mut self, ui: &mut Ui, t: f32, error: Option<&str>) {
        let phira = self.source == Source::Phira;
        let card = Rect::new(-0.52, -0.20, 1.04, 0.40);
        ui.fill_rect(card, Color::new(0.05, 0.05, 0.06, 0.97));
        ui.fill_rect(Rect::new(card.x, card.y, card.w, 0.006), PHI_GOLD);

        ui.text(if phira { "查询 Phira 成绩" } else { "登录 Phigros" })
            .pos(card.x + 0.045, card.y + 0.062)
            .anchor(0., 0.5)
            .size(0.55)
            .color(WHITE)
            .draw();
        ui.text(if phira {
            "填 Phira 用户 ID（数字最准）或用户名，数据来自 Phira 官方 API"
        } else {
            "粘贴 sessionToken（抓包得到的那串，phi-plugin 的 bind 用的也是它）"
        })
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
            let (label, color) = if phira {
                if self.phira_user.is_empty() {
                    ("点这里填 Phira 用户 ID 或用户名".to_string(), semi_white(0.32))
                } else {
                    (format!("{} · 点此修改", self.phira_user), WHITE)
                }
            } else if self.token.is_empty() {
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

        // 登录 / 查询按钮
        let br = Rect::new(card.right() - 0.235, card.y + 0.150, 0.19, 0.080);
        self.login_btn.build(ui, t, br, |ui, path| {
            ui.fill_path(&path, Color::new(0.93, 0.93, 0.94, 1.));
            ui.text(if phira { "查询" } else { "登录" })
                .pos(br.center().x, br.center().y)
                .anchor(0.5, 0.5)
                .size(0.47)
                .color(BLACK)
                .draw();
        });

        if phira {
            ui.text("Phira 的 rks 和 Best 池是公开的，不用登录、不用 token")
                .pos(card.x + 0.045, card.y + 0.295)
                .anchor(0., 0.5)
                .size(0.27)
                .color(semi_white(0.4))
                .max_width(card.w - 0.09)
                .draw();
        } else {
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
        }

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

    /// PV服排行榜：两列 × 10 行，前 3 名按金/银/铜上色；上方一排分榜切换
    fn render_board(&mut self, ui: &mut Ui, t: f32) {
        let top = ui.top;
        ui.text("RKS 排行榜")
            .pos(-0.90, -top + 0.244)
            .anchor(0., 0.5)
            .size(0.40)
            .color(WHITE)
            .draw_using(&BOLD_FONT);

        // 分榜：普通 / 键盘 / 1·20·50·100·200 HP（排在上面那排 tab 下面，别压上去）
        {
            let y = -top + 0.315;
            let gap = 0.008f32;
            let w = (1.84 - gap * 6.) / 7.;
            for (i, (name, _)) in BOARD_MODES.iter().enumerate() {
                let x = -0.92 + i as f32 * (w + gap);
                let r = Rect::new(x, y, w, 0.040);
                let on = self.board_mode == i;
                self.mode_btns[i].build(ui, t, r, |ui, path| {
                    ui.fill_path(
                        &path,
                        if on {
                            Color::new(0.93, 0.93, 0.94, 1.)
                        } else {
                            Color::new(0.13, 0.13, 0.15, 1.)
                        },
                    );
                    ui.text(*name)
                        .pos(r.center().x, r.center().y)
                        .anchor(0.5, 0.5)
                        .size(0.21)
                        .color(if on { BLACK } else { semi_white(0.70) })
                        .draw_using(&BOLD_FONT);
                });
            }
        }

        if self.board_loading {
            let secs = self.started.map(|s| s.elapsed().as_secs_f32()).unwrap_or(0.);
            ui.text(format!("正在读取排行榜… {secs:.1}s"))
                .pos(0., 0.)
                .anchor(0.5, 0.5)
                .size(0.55)
                .color(semi_white(0.8))
                .draw();
            return;
        }
        if let Some(err) = self.board_err.clone() {
            ui.text(err.as_str())
                .pos(0., -0.02)
                .anchor(0.5, 0.5)
                .size(0.40)
                .color(Color::new(1., 0.42, 0.42, 1.))
                .max_width(1.6)
                .draw();
            ui.text("点上面的榜单按钮可以重试")
                .pos(0., 0.06)
                .anchor(0.5, 0.5)
                .size(0.28)
                .color(semi_white(0.45))
                .draw();
            return;
        }
        if self.board_rows.is_empty() {
            ui.text("这个榜还没有成绩")
                .pos(0., -0.02)
                .anchor(0.5, 0.5)
                .size(0.46)
                .color(semi_white(0.7))
                .draw();
            ui.text(self.mode_hint())
                .pos(0., 0.06)
                .anchor(0.5, 0.5)
                .size(0.24)
                .color(semi_white(0.38))
                .draw();
            return;
        }

        let list_top = -top + 0.375;
        let row_h = 0.056f32;
        let col_w = 0.90f32;
        let total = self.board_rows.len();
        for (i, row) in self.board_rows.iter().enumerate().take(20) {
            let col = (i / 10) as f32;
            let line = (i % 10) as f32;
            let x = -0.92 + col * 0.96;
            let y = list_top + line * row_h;
            let r = Rect::new(x, y, col_w, row_h * 0.94);
            let cy = r.center().y;
            ui.fill_rect(r, Color::new(1., 1., 1., 0.035));

            // 名次：前三名用奖牌色
            let medal = match row.rank {
                1 => Color::new(1., 0.84, 0.30, 1.),
                2 => Color::new(0.80, 0.84, 0.90, 1.),
                3 => Color::new(0.90, 0.62, 0.36, 1.),
                _ => semi_white(0.55),
            };
            ui.fill_rect(Rect::new(x, y, 0.004, row_h * 0.94), medal);            ui.text(format!("{}", row.rank))
                .pos(x + 0.020, cy)
                .anchor(0., 0.5)
                .size(0.30)
                .color(medal)
                .draw_using(&PGR_FONT);

            ui.text(&row.name)
                .pos(x + 0.085, cy)
                .anchor(0., 0.5)
                .size(0.32)
                .color(if row.rank <= 3 { WHITE } else { semi_white(0.86) })
                .max_width(0.44)
                .draw();

            ui.text(format!("{:.4}", row.rks))
                .pos(x + col_w - 0.014, cy)
                .anchor(1., 0.5)
                .size(0.34)
                .color(medal)
                .draw_using(&PGR_FONT);
        }

        ui.text(format!(
            "{}榜 · 共 {} 人 · 显示前 {} 名 · 每谱取最佳，前 20 条按 1−0.02i 加权",
            BOARD_MODES[self.board_mode].0,
            total,
            total.min(20)
        ))
        .pos(-0.92, top - 0.048)
        .anchor(0., 0.5)
        .size(0.22)
        .color(semi_white(0.34))
        .draw();
    }

    /// 空榜时给一句这个榜收什么成绩
    fn mode_hint(&self) -> &'static str {
        match BOARD_MODES[self.board_mode].1 {
            "keyboard" => "开着键盘游玩打的成绩会进这个榜",
            "hp1" => "1 HP（Perfect 以外都掉血）的成绩会进这个榜",
            "hp20" => "20 HP（Perfect 以外都掉血）的成绩会进这个榜",
            "hp50" => "50 HP（Perfect 以外都掉血）的成绩会进这个榜",
            "hp100" => "100 HP（Bad/Miss 掉血）的成绩会进这个榜",
            "hp200" => "200 HP（Bad/Miss 掉血）的成绩会进这个榜",
            _ => "不带键盘、不开 HP 的普通成绩进这个榜，总 rks 也只算这里",
        }
    }

    /// PV服返回的 Best 30 → 页面通用的 B30 结构（rks 用服务器算的，不再走官方）
    fn mine_to_b30(m: crate::board::MyB30) -> B30 {
        let mut plays = Vec::new();
        let mut level_counts = [0usize; 4];
        let (mut clear, mut fc, mut phi) = (0usize, 0usize, 0usize);
        for r in &m.records {
            // 没有难度档位信息，按定数粗分：<8 EZ / <12 HD / <15 IN / 其余 AT
            let level = if r.diff >= 15.0 {
                3
            } else if r.diff >= 12.0 {
                2
            } else if r.diff >= 8.0 {
                1
            } else {
                0
            };
            let acc = if r.accuracy > 1.5 { r.accuracy / 100.0 } else { r.accuracy };
            level_counts[level] += 1;
            if r.score >= 700_000 {
                clear += 1;
            }
            if r.full_combo {
                fc += 1;
            }
            if r.score >= 1_000_000 {
                phi += 1;
            }
            plays.push(phiscore::Play {
                id: r.chart.to_string(),
                song: if r.name.is_empty() {
                    format!("谱面 #{}", r.chart)
                } else {
                    r.name.clone()
                },
                level,
                diff: r.diff,
                score: r.score as i32,
                acc,
                fc: r.full_combo,
                rating: r.rating,
                ill: phiscore::cached_ill(&r.chart.to_string()),
            });
        }
        plays.sort_by(|a, b| b.rating.total_cmp(&a.rating));
        B30 {
            nickname: if m.name.is_empty() {
                format!("#{}", m.player)
            } else {
                m.name.clone()
            },
            rks: m.rks,
            plays,
            total: m.plays.max(0) as usize,
            level_counts,
            clear,
            fc,
            phi,
            phira: true,
        }
    }

    fn render_list(&mut self, ui: &mut Ui, t: f32, b30: &B30) {
        let top = ui.top;
        let list_top = -top + 0.492;
        let list_bottom = top - 0.076;
        // 满 30 条时两列各 15 行；Phira 的 Best 池只有 20 条，按实际条数均分两列，别留半屏空
        let shown = b30.plays.len().min(30).max(1);
        let gap = 0.008f32;
        // 行高不再按「剩余高度 ÷ 行数」硬拉：条数少的时候会把一条成绩撑成半屏，
        // 这里给一个上限，剩下用留白。
        let max_row_h = 0.150f32;
        let avail = (list_bottom - list_top).max(0.1);
        let rows_fit = ((avail + gap) / (0.050 + gap)).floor().max(1.) as usize;
        let rows = shown.div_ceil(2).clamp(1, 15).min(rows_fit);
        let row_h = ((avail - gap * (rows - 1) as f32) / rows as f32).min(max_row_h);
        let cols = shown.div_ceil(rows).clamp(1, 2);
        let col_gap = 0.020f32;
        let col_w = (1.92 - col_gap * (cols - 1) as f32) / cols as f32;
        let x0 = -0.96;
        // 条数少的时候整块垂直居中，别让两三条成绩孤零零挂在顶上
        let grid_h = rows as f32 * row_h + gap * (rows - 1) as f32;
        let grid_top = list_top + (avail - grid_h) * 0.5;

        for (n, play) in b30.plays.iter().enumerate().take(rows * cols) {
            let col = n / rows;
            let row = n % rows;
            let x = x0 + col as f32 * (col_w + col_gap);
            let y = grid_top + row as f32 * (row_h + gap);
            let r = Rect::new(x, y, col_w, row_h);
            let cy = r.center().y;
            let lc = level_color(play.level);
            let pad = (row_h * 0.11).clamp(0.004, 0.012);

            // 卡片：交替深浅 + 左侧难度色条
            ui.fill_path(
                &r.rounded(0.010),
                Color::new(1., 1., 1., if row % 2 == 0 { 0.052 } else { 0.030 }),
            );
            ui.fill_path(
                &Rect::new(x + pad * 0.7, y + pad, 0.0045, row_h - pad * 2.).rounded(0.002),
                lc,
            );

            // 曲绘缩略图（缺图就用难度色压一层）
            let th = (row_h - pad * 2.).min(0.098);
            let tr = Rect::new(x + pad * 0.7 + 0.013, cy - th / 2., th, th);
            match self.thumbs.get(n).and_then(|t| t.as_ref()) {
                Some(tex) => ui.fill_rect(tr, (**tex, tr, ScaleType::CropCenter)),
                None => ui.fill_rect(tr, Color::new(lc.r * 0.28, lc.g * 0.28, lc.b * 0.28, 1.)),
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
            let rank_x = tr.right() + 0.012;
            ui.text(rank)
                .pos(rank_x, cy + row_h * 0.02)
                .anchor(0., 0.5)
                .size(if rank == "PHI" { 0.24 } else { 0.34 })
                .color(rank_c)
                .draw_using(&BOLD_FONT);

            // 曲名 + 下面一行难度信息
            let name_x = rank_x + 0.058;
            let two_line = row_h > 0.052;
            ui.text(&play.song)
                .pos(name_x, if two_line { cy - row_h * 0.17 } else { cy })
                .anchor(0., 0.5)
                .size(0.295)
                .color(WHITE)
                .max_width((col_w * 0.42).max(0.10))
                .draw_using(&BOLD_FONT);
            if two_line {
                ui.text(phiscore::level_name(play.level))
                    .pos(name_x, cy + row_h * 0.24)
                    .anchor(0., 0.5)
                    .size(0.185)
                    .color(lc)
                    .draw_using(&BOLD_FONT);
                ui.text(format!("{:.1}", play.diff))
                    .pos(name_x + 0.040, cy + row_h * 0.24)
                    .anchor(0., 0.5)
                    .size(0.185)
                    .color(semi_white(0.50))
                    .draw_using(&PGR_FONT);
            }

            // 右侧：分数 + 下面一行 准确率 · 单曲 RKS
            let score_color = if play.score >= 1_000_000 {
                PHI_GOLD
            } else if play.fc {
                Color::new(0.45, 0.78, 1.0, 1.)
            } else {
                WHITE
            };
            ui.text(format!("{}", play.score))
                .pos(r.right() - pad - 0.004, if two_line { cy - row_h * 0.19 } else { cy })
                .anchor(1., 0.5)
                .size(0.300)
                .color(score_color)
                .draw_using(&PGR_FONT);
            if two_line {
                ui.text(format!("{:.2}", play.rating))
                    .pos(r.right() - pad - 0.004, cy + row_h * 0.25)
                    .anchor(1., 0.5)
                    .size(0.195)
                    .color(if play.rating >= 14. { PHI_GOLD } else { semi_white(0.72) })
                    .draw_using(&PGR_FONT);
                ui.text(format!("{:.2}%", play.acc * 100.))
                    .pos(r.right() - pad - 0.004 - col_w * 0.115, cy + row_h * 0.25)
                    .anchor(1., 0.5)
                    .size(0.195)
                    .color(semi_white(0.44))
                    .draw_using(&PGR_FONT);
            }
        }
        ui.text(format!(
            "共 {} 条成绩 · 来自 {}",
            b30.total,
            match self.source {
                Source::Mine => "Phira-Vrenxz 服务器",
                Source::Phira => "Phira OpenAPI",
                Source::Phigros => "Phigros 云存档",
                Source::Board => "Phira-Vrenxz 服务器",
            }
        ))
            .pos(-0.90, top - 0.022)
            .anchor(0., 0.5)
            .size(0.27)
            .color(semi_white(0.32))
            .draw();

        // 切换查询用户（成绩出来以后才出现，点开输入框换个人/换个号）
        let sr = Rect::new(0.60, top - 0.072, 0.36, 0.048);
        self.switch_btn.build(ui, t, sr, |ui, path| {
            ui.fill_path(&path, Color::new(1., 1., 1., 0.06));
            ui.text(if b30.phira { "切换查询用户" } else { "切换查询账号" })
                .pos(sr.center().x, sr.center().y)
                .anchor(0.5, 0.5)
                .size(0.24)
                .color(semi_white(0.80))
                .draw();
        });

        // 刷新
        let rr = Rect::new(0.498, -top + 0.248, 0.132, 0.058);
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
        let er = Rect::new(0.640, -top + 0.248, 0.290, 0.058);
        self.export_btn.build(ui, t, er, |ui, path| {
            ui.fill_path(&path, Color::new(0.93, 0.93, 0.94, 1.));
            ui.text(crate::share::deliver_label())
                .pos(er.center().x, er.center().y)
                .anchor(0.5, 0.5)
                .size(0.24)
                .color(BLACK)
                .draw();
        });
    }
}
