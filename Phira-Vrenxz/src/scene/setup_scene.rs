//! 首次启动引导：语言 → 登录 → 音频 → 通用 → 新手教程 / 完成。
//!
//! 版式照 phira-firefly 的 onboarding：背景直接铺主页图并压暗，内容是一列贴在
//! 屏幕右侧竖着排，按钮统一做平行四边形斜切。不用居中卡片、页码计数和步骤圆点。
//! 登录页只收邮箱与密码，用户名只在「注册」子页出现。

use crate::{
    client::Client,
    get_data, get_data_mut,
    login::Login,
    mp::theme,
    popup::ChooseButton,
    save_data,
    scene::{BGM_VOLUME_UPDATED, StartupLoadingScene},
    splash_ui::{self, Backdrop},
    sync_data,
};
use anyhow::Result;
use macroquad::prelude::*;
use prpr::{
    core::BOLD_FONT,
    ext::semi_white,
    scene::{NextScene, Scene, show_message},
    time::TimeManager,
    ui::{DRectButton, FontArc, Scroll, Slider, Ui, PREFER_REDUCED_MOTION},
};
use prpr_l10n::{LanguageIdentifier, LANG_IDENTS, LANG_NAMES};
use std::sync::atomic::Ordering;

#[cfg(feature = "hykb")]
use crate::icons::Icons;
#[cfg(feature = "hykb")]
use prpr::task::Task;
#[cfg(feature = "hykb")]
use std::sync::Arc;

const FADE_IN: f32 = 0.4;

/// 顶部标题
const FS_TITLE: f32 = 0.95;
const TITLE_TOP: f32 = 0.14;

/// 行文字 / 按钮文字
const FS_LABEL: f32 = 0.6;
const FS_BTN: f32 = 0.6;
/// 设置页那种行内标签的字号
const FS_ROW: f32 = 0.48;
/// 值控件里的文字（下拉、数字）
const FS_CTL: f32 = 0.36;
/// 行内控件的标准高度，沿用设置页的 0.046
const CTL_H: f32 = 0.05;

const BTN_W: f32 = 0.6;
const BTN_H: f32 = 0.12;

const INPUT_H: f32 = 0.1;

const SLIDER_W: f32 = 0.30;

const CHOICE_W: f32 = 0.26;

const SWITCH_W: f32 = 0.13;

const SAVE_DELAY: f32 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Language,
    Login,
    Volume,
    General,
    Finish,
}

impl Step {
    const ALL: [Step; 5] = [Step::Language, Step::Login, Step::Volume, Step::General, Step::Finish];

    #[inline]
    fn index(self) -> usize {
        Self::ALL.iter().position(|it| *it == self).unwrap_or(0)
    }

    fn title(self) -> String {
        match self {
            Step::Language => l10n::login::select_language(),
            Step::Login => l10n::login::login(),
            Step::Volume => l10n::settings::audio(),
            Step::General => l10n::settings::general(),
            Step::Finish => crate::tr!("设置完成").to_owned(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoginField {
    Email,
    Name,
    Pwd,
    Code,
}

/// 游戏内字段 → 原生输入点的稳定 id
#[cfg(target_os = "windows")]
fn native_field(f: LoginField) -> &'static str {
    match f {
        LoginField::Email => "setup_email",
        LoginField::Name => "setup_name",
        LoginField::Pwd => "setup_pwd",
        LoginField::Code => "setup_code",
    }
}

pub struct SetupScene {
    fallback: FontArc,
    step: Step,
    enter_time: f32,

    lang_scroll: Scroll,
    lang_btns: Vec<DRectButton>,
    lang_selected: usize,

    login: Option<Login>,

    #[cfg(feature = "hykb")]
    icons_task: Option<Task<Result<Arc<Icons>>>>,

    t_email: String,
    t_name: String,
    t_pwd: String,
    t_code: String,
    active: Option<LoginField>,
    /// 登录页 → 注册子页
    in_reg: bool,
    input_email: DRectButton,
    input_name: DRectButton,
    input_pwd: DRectButton,
    input_code: DRectButton,
    btn_code: DRectButton,
    /// 注册页「获取验证码」的异步任务
    code_task: Option<prpr::task::Task<Result<String>>>,
    btn_skip: DRectButton,
    btn_reg: DRectButton,
    btn_login: DRectButton,
    btn_back: DRectButton,
    /// 本次登录/注册是玩家自己点的，成功后自动翻页
    pending_login: bool,
    /// 上一帧实际画出来的字段（Windows 上交给原生输入点）
    #[cfg(target_os = "windows")]
    native_visible: Vec<&'static str>,
    last_field_click: Option<(LoginField, f32)>,

    music_slider: Slider,
    sfx_slider: Slider,
    bgm_slider: Slider,
    offset_slider: Slider,
    perf_btn: ChooseButton,
    /// 性能档位下拉的选项是用哪种语言生成的：语言一换就得重建，
    /// 否则「选中文后性能档位还是英文」（选项字符串是构造时抓的）
    perf_lang: Option<String>,
    motion_btn: DRectButton,
    tutorial_btn: DRectButton,

    next_btn: DRectButton,

    /// 主页那块底板（主图 + 穹顶/TriGrid + 粒子）
    backdrop: Backdrop,

    save_time: f32,

    pending: Option<NextScene>,
}

impl SetupScene {
    pub fn new(fallback: FontArc) -> Self {
        let lang_selected = get_data()
            .language
            .as_ref()
            .and_then(|it| it.parse::<LanguageIdentifier>().ok())
            .and_then(|ident| LANG_IDENTS.iter().position(|it| *it == ident))
            .unwrap_or_default();

        let step = std::env::var("PHIRA_SETUP_STEP")
            .ok()
            .and_then(|it| it.parse::<usize>().ok())
            .and_then(|n| Step::ALL.get(n.saturating_sub(1)).copied())
            .unwrap_or(Step::Language);
        Self {
            fallback,
            step,
            enter_time: f32::NAN,
            lang_scroll: Scroll::new(),
            lang_btns: (0..LANG_NAMES.len()).map(|_| DRectButton::new()).collect(),
            lang_selected,
            login: None,
            #[cfg(feature = "hykb")]
            icons_task: None,
            t_email: String::new(),
            t_name: String::new(),
            t_pwd: String::new(),
            t_code: String::new(),
            active: None,
            in_reg: false,
            input_email: DRectButton::new(),
            input_name: DRectButton::new(),
            input_pwd: DRectButton::new(),
            input_code: DRectButton::new(),
            btn_code: DRectButton::new().with_radius(0.012).with_elevation(0.004),
            code_task: None,
            btn_skip: DRectButton::new(),
            btn_reg: DRectButton::new(),
            btn_login: DRectButton::new(),
            btn_back: DRectButton::new(),
            pending_login: false,
            #[cfg(target_os = "windows")]
            native_visible: Vec::new(),
            last_field_click: None,
            music_slider: Slider::new(0.0..1.0, 0.01),
            sfx_slider: Slider::new(0.0..1.0, 0.01),
            bgm_slider: Slider::new(0.0..1.0, 0.01),
            offset_slider: Slider::new(-0.5..0.5, 0.005),
            perf_btn: ChooseButton::new()
                .with_options(l10n::settings::perf_tiers())
                .with_selected(get_data().config.performance.min(5) as usize),
            perf_lang: get_data().language.clone(),
            motion_btn: DRectButton::new(),
            tutorial_btn: DRectButton::new(),
            next_btn: DRectButton::new(),
            backdrop: Backdrop::new(),
            save_time: f32::INFINITY,
            pending: None,
        }
    }

    /// 内容列：宽屏贴在屏幕右侧（左边留出主页图），窄屏铺满居中
    fn band(ui: &Ui) -> (f32, f32) {
        let sr = ui.screen_rect();
        let wide = sr.w > 1.55;
        if wide {
            let w = (sr.w * 0.40).clamp(0.68, 0.95);
            let x = sr.right() - 0.16 - w;
            (x, w)
        } else {
            let w = (sr.w * 0.86).min(0.95);
            (-w * 0.5, w)
        }
    }

    fn title(ui: &mut Ui, s: &str) {
        let (x0, w) = Self::band(ui);
        let y = -ui.top + TITLE_TOP;
        // 与下方输入框/滑条同一左边界；先垫一层暗影，贴到亮处也读得清
        for (color, off) in [
            (prpr::ext::semi_black(0.55), 0.008),
            (WHITE, 0.),
        ] {
            ui.text(s)
                .pos(x0 + off, y + off)
                .anchor(0., 0.5)
                .size(FS_TITLE)
                .color(color)
                .no_baseline()
                .draw_using(&BOLD_FONT);
        }
        let _ = w;
    }

    fn bottom(ui: &Ui) -> f32 {
        ui.top - 0.17
    }

    fn label(ui: &mut Ui, x: f32, cy: f32, s: &str) {
        // 右侧要给滑块的数值/±留位置，标签最多占 0.36
        theme::text_left(ui, x, cy, FS_LABEL, semi_white(0.9), s, 0.36);
    }

    /// 底部按钮：平行四边形，白底为「继续」，深底为次要操作
    fn nav(ui: &mut Ui, btn: &mut DRectButton, t: f32, label: &str, primary: bool) {
        let (x0, w) = Self::band(ui);
        let r = Rect::new(x0 + (w - BTN_W) * 0.5, Self::bottom(ui), BTN_W, BTN_H);
        btn.render_text(ui, r, t, label, FS_BTN, primary);
    }

    /// 一行「标签 + 控件」：标签贴左，控件贴右（尺寸与设置页一致）
    fn row_label(ui: &mut Ui, x0: f32, w: f32, cy: f32, s: &str) {
        ui.text(s)
            .pos(x0, cy)
            .anchor(0., 0.5)
            .size(FS_ROW)
            .max_width((w - 0.34).max(0.12))
            .color(WHITE)
            .draw();
    }

    /// 滑块右上角的小号数值，和设置页一样浮在轨道上方
    fn slider_value(ui: &mut Ui, cr: Rect, s: &str) {
        ui.text(s)
            .pos(cr.right(), cr.y + cr.h * 0.46 - 0.002)
            .anchor(1., 1.)
            .size(0.26)
            .color(semi_white(0.75))
            .draw();
    }

    fn track_of(cr: Rect) -> Rect {
        Rect::new(cr.x, cr.y + cr.h * 0.46, cr.w, cr.h * 0.34)
    }

    fn ctrl_rect(x0: f32, w: f32, cy: f32, cw: f32, ch: f32) -> Rect {
        Rect::new(x0 + w - cw, cy - ch * 0.5, cw, ch)
    }

    fn render_lang(&mut self, ui: &mut Ui, t: f32) {
        let (x0, w) = Self::band(ui);
        let top = ui.top;
        let area = Rect::new(x0, -top + 0.30, w, (2. * top - 0.50).max(0.2));
        self.lang_scroll.size((area.w, area.h));
        ui.scope(|ui| {
            ui.dx(area.x);
            ui.dy(area.y);
            self.lang_scroll.render(ui, |ui| {
                let mut h = 0.;
                for (i, (btn, name)) in self.lang_btns.iter_mut().zip(LANG_NAMES.iter()).enumerate() {
                    let rr = Rect::new(0., h, area.w, 0.11);
                    btn.render_text(ui, rr, t, *name, FS_LABEL, i == self.lang_selected);
                    h += 0.12;
                }
                (area.w, h)
            });
        });
        let label = l10n::library::next_page();
        Self::nav(ui, &mut self.next_btn, t, &label, true);
    }

    fn render_login(&mut self, ui: &mut Ui, t: f32) {
        let (x0, w) = Self::band(ui);
        let by = Self::bottom(ui);
        // 登录页底部按钮自己排，主按钮这一帧不一定画，先清掉它的命中区
        self.next_btn.invalidate();

        if let Some(me) = &get_data().me {
            let name = me.name.clone();
            let logged_in = l10n::login::logged_in();
            let cy = -0.1;
            Self::label(ui, x0, cy - 0.05, &name);
            theme::text_left(ui, x0, cy + 0.06, FS_BTN * 0.6, semi_white(0.55), &logged_in, w);
            let label = l10n::library::next_page();
            Self::nav(ui, &mut self.next_btn, t, &label, true);
            return;
        }

        let email = l10n::login::email();
        let name = l10n::login::username();
        let pwd = l10n::login::password();

        if self.in_reg {
            let r0 = Rect::new(x0, -0.30, w, INPUT_H);
            let r1 = Rect::new(x0, -0.16, w, INPUT_H);
            let r2 = Rect::new(x0, -0.02, w, INPUT_H);
            let d_email = self.field_display(LoginField::Email);
            let d_name = self.field_display(LoginField::Name);
            let d_pwd = self.field_display(LoginField::Pwd);
            let d_code = self.field_display(LoginField::Code);
            self.input_email.render_input(ui, r0, t, &d_email, &email, FS_LABEL);
            self.input_name.render_input(ui, r1, t, &d_name, &name, FS_LABEL);
            self.input_pwd.render_input(ui, r2, t, &d_pwd, &pwd, FS_LABEL);
            // 验证码一行：左边输入框，右边「获取验证码」
            let code_label = l10n::login::email_code();
            let btn_label = l10n::login::send_code();
            let btn_w = 0.26_f32.min(w * 0.38);
            let r3 = Rect::new(x0, 0.12, w - btn_w - 0.02, INPUT_H);
            self.input_code
                .render_input(ui, r3, t, &d_code, &code_label, FS_LABEL * 0.82);
            self.btn_code.render_text(
                ui,
                Rect::new(x0 + w - btn_w, 0.12, btn_w, INPUT_H),
                t,
                &btn_label,
                FS_LABEL * 0.78,
                true,
            );
            #[cfg(target_os = "windows")]
            {
                self.native_visible.push("setup_email");
                self.native_visible.push("setup_name");
                self.native_visible.push("setup_pwd");
                self.native_visible.push("setup_code");
                self.draw_native_caret(ui, t);
            }

            let back = crate::tr!("返回登录").to_owned();
            let reg = l10n::login::register();
            let rx = x0 + (w - 0.7) * 0.5;
            self.btn_back.render_text(ui, Rect::new(rx, by, 0.32, BTN_H), t, &back, FS_BTN, false);
            self.btn_reg
                .render_text(ui, Rect::new(rx + 0.38, by, 0.32, BTN_H), t, &reg, FS_BTN, true);
        } else {
            let r0 = Rect::new(x0, -0.20, w, INPUT_H);
            let r1 = Rect::new(x0, -0.05, w, INPUT_H);
            let d_email = self.field_display(LoginField::Email);
            let d_pwd = self.field_display(LoginField::Pwd);
            self.input_email.render_input(ui, r0, t, &d_email, &email, FS_LABEL);
            self.input_pwd.render_input(ui, r1, t, &d_pwd, &pwd, FS_LABEL);
            #[cfg(target_os = "windows")]
            {
                self.native_visible.push("setup_email");
                self.native_visible.push("setup_pwd");
                self.draw_native_caret(ui, t);
            }

            let skip = crate::tr!("跳过").to_owned();
            let reg = l10n::login::register();
            let login = l10n::login::login();
            let bw = ((w - 0.06) / 3.).min(0.26);
            let rx = x0 + (w - (bw * 3. + 0.06)) * 0.5;
            self.btn_skip
                .render_text(ui, Rect::new(rx, by, bw, BTN_H), t, &skip, FS_BTN, false);
            self.btn_reg.render_text(
                ui,
                Rect::new(rx + bw + 0.03, by, bw, BTN_H),
                t,
                &reg,
                FS_BTN,
                false,
            );
            let busy = self.login.as_ref().is_some_and(|it| it.busy());
            self.btn_login.render_text(
                ui,
                Rect::new(rx + (bw + 0.03) * 2., by, bw, BTN_H),
                t,
                &login,
                FS_BTN,
                !busy,
            );
        }
    }

    #[cfg(target_os = "windows")]
    fn draw_native_caret(&mut self, ui: &mut Ui, t: f32) {
        let Some(f) = self.active else { return };
        let (x0, w) = Self::band(ui);
        let (r, text, masked) = match (self.in_reg, f) {
            (true, LoginField::Email) => (Rect::new(x0, -0.30, w, INPUT_H), &self.t_email, false),
            (true, LoginField::Name) => (Rect::new(x0, -0.16, w, INPUT_H), &self.t_name, false),
            (true, LoginField::Pwd) => (Rect::new(x0, -0.02, w, INPUT_H), &self.t_pwd, true),
            (true, LoginField::Code) => (Rect::new(x0, 0.12, w, INPUT_H), &self.t_code, false),
            (false, LoginField::Email) => (Rect::new(x0, -0.20, w, INPUT_H), &self.t_email, false),
            (false, LoginField::Pwd) => (Rect::new(x0, -0.05, w, INPUT_H), &self.t_pwd, true),
            (false, LoginField::Name) => return,
            (false, LoginField::Code) => return,
        };
        let id = native_field(f);
        let sel = crate::native_edit::selection(id);
        crate::native_edit::draw_caret_and_selection(ui, r, text, masked, sel, FS_LABEL, t);
    }

    fn render_volume(&mut self, ui: &mut Ui, t: f32) {
        let (x0, w) = Self::band(ui);
        let mut cy = -0.22;
        {
            let v = get_data_mut().config.volume_music;
            Self::row_label(ui, x0, w, cy, &l10n::settings::music());
            let cr = Self::ctrl_rect(x0, w, cy, SLIDER_W, CTL_H);
            Self::slider_value(ui, cr, &format!("{:.0}%", v * 100.));
            self.music_slider.render_flat(ui, Self::track_of(cr), v);
        }
        cy += 0.20;
        {
            let v = get_data_mut().config.volume_sfx;
            Self::row_label(ui, x0, w, cy, &l10n::settings::sfx());
            let cr = Self::ctrl_rect(x0, w, cy, SLIDER_W, CTL_H);
            Self::slider_value(ui, cr, &format!("{:.0}%", v * 100.));
            self.sfx_slider.render_flat(ui, Self::track_of(cr), v);
        }
        cy += 0.20;
        {
            let v = get_data_mut().config.volume_bgm;
            Self::row_label(ui, x0, w, cy, &l10n::settings::bgm());
            let cr = Self::ctrl_rect(x0, w, cy, SLIDER_W, CTL_H);
            Self::slider_value(ui, cr, &format!("{:.0}%", v * 100.));
            self.bgm_slider.render_flat(ui, Self::track_of(cr), v);
        }
        let label = l10n::library::next_page();
        Self::nav(ui, &mut self.next_btn, t, &label, true);
    }

    fn render_general(&mut self, ui: &mut Ui, t: f32) {
        let (x0, w) = Self::band(ui);
        let mut cy = -0.22;
        {
            let v = get_data_mut().config.offset;
            Self::row_label(ui, x0, w, cy, &l10n::settings::cali());
            let cr = Self::ctrl_rect(x0, w, cy, SLIDER_W, CTL_H);
            Self::slider_value(ui, cr, &format!("{v:.0}ms", v = v * 1000.));
            self.offset_slider.render_flat(ui, Self::track_of(cr), v);
        }
        cy += 0.22;
        {
            Self::row_label(ui, x0, w, cy, &l10n::settings::perf());
            let cr = Self::ctrl_rect(x0, w, cy, CHOICE_W, CTL_H);
            self.perf_btn.render_flat(ui, cr, t, FS_CTL);
        }
        cy += 0.22;
        {
            let on = get_data().prefer_reduced_motion;
            Self::row_label(ui, x0, w, cy, &l10n::settings::reduced_motion());
            let cr = Self::ctrl_rect(x0, w, cy, SWITCH_W, CTL_H + 0.01);
            crate::page::render_switch(ui, cr, t, &mut self.motion_btn, on);
        }
        let label = l10n::library::next_page();
        Self::nav(ui, &mut self.next_btn, t, &label, true);
    }

    fn render_finish(&mut self, ui: &mut Ui, t: f32) {
        let (x0, w) = Self::band(ui);
        let mut cy = -0.14;
        {
            let (value, color) = match &get_data().me {
                Some(me) => (me.name.clone(), semi_white(0.95)),
                None => (l10n::home::not_logged_in(), semi_white(0.5)),
            };
            Self::row_label(ui, x0, w, cy, &l10n::login::login());
            theme::text_right(ui, x0 + w, cy, FS_CTL, color, &value, w * 0.6);
        }
        cy += 0.22;
        {
            let on = get_data().play_tutorial;
            Self::row_label(ui, x0, w, cy, &l10n::settings::tutorial());
            let cr = Self::ctrl_rect(x0, w, cy, SWITCH_W, CTL_H + 0.01);
            crate::page::render_switch(ui, cr, t, &mut self.tutorial_btn, on);
        }
        let label = crate::tr!("进入游戏");
        Self::nav(ui, &mut self.next_btn, t, label, true);
    }

    #[cfg(not(feature = "hykb"))]
    fn ensure_login(&mut self, _t: f32) {
        if self.login.is_none() {
            self.login = Some(Login::new_bare());
        }
    }

    #[cfg(feature = "hykb")]
    fn ensure_login(&mut self, _t: f32) {
        if self.login.is_some() {
            return;
        }
        if self.icons_task.is_none() {
            self.icons_task = Some(Task::new(async { Ok(Arc::new(Icons::new().await?)) }));
            return;
        }
        let Some(task) = &mut self.icons_task else { return };
        let Some(res) = task.take() else { return };
        self.icons_task = None;
        match res {
            Ok(icons) => self.login = Some(Login::new(icons)),
            Err(err) => prpr::scene::show_error(err),
        }
    }

    fn submit_login(&mut self, t: f32) {
        self.finish_editing();
        if self.login.as_ref().is_some_and(|it| it.busy()) {
            return;
        }
        self.ensure_login(t);
        let email = self.t_email.clone();
        let pwd = self.t_pwd.clone();
        self.pending_login = true;
        if let Some(login) = &mut self.login {
            login.submit_email_login(email, pwd);
        }
    }

    fn submit_register(&mut self, t: f32) {
        self.finish_editing();
        if self.login.as_ref().is_some_and(|it| it.busy()) {
            return;
        }
        self.ensure_login(t);
        let email = self.t_email.clone();
        let name = self.t_name.clone();
        let pwd = self.t_pwd.clone();
        let code = self.t_code.clone();
        self.pending_login = true;
        if let Some(login) = &mut self.login {
            login.submit_email_register(email, name, pwd, code);
        }
    }

    /// 注册页「获取验证码」：先本地检查邮箱格式，再让服务端发信
    fn send_code(&mut self) {
        let email = self.t_email.trim().to_owned();
        if !email.contains('@') || !email.contains('.') {
            show_message(crate::tr!("邮箱不合法").to_owned()).error();
            return;
        }
        if self.code_task.is_some() {
            return;
        }
        self.code_task = Some(prpr::task::Task::new(async move {
            Client::request_register_code(&email).await
        }));
    }

    fn activate(&mut self, f: LoginField, t: f32) {
        // iOS 上 miniquad 拿不到软键盘的字符事件：直接在游戏内框里打不了字，
        // 走原生弹窗（ios_input）拿文本，再由 update 里的 take_input 写回字段。
        #[cfg(target_os = "ios")]
        {
            let _ = t;
            self.ios_field_input(f);
            self.active = None;
        }
        #[cfg(not(target_os = "ios"))]
        {
            self.active = Some(f);
            // 双击同一字段 = 全选
            let dbl = matches!(self.last_field_click, Some((last, at)) if last == f && t - at < 0.4);
            self.last_field_click = Some((f, t));
            #[cfg(target_os = "windows")]
            if dbl && !self.field_mut(f).is_empty() {
                crate::native_edit::select_all(native_field(f));
            }
            let _ = dbl;
            unsafe { get_internal_gl() }.quad_context.show_keyboard(true);
        }
    }

    /// iOS：弹原生输入框取文本（标题/提示用当前语言的登录页词条）
    #[cfg(target_os = "ios")]
    fn ios_field_input(&self, f: LoginField) {
        use inputbox::InputMode;
        let (id, title, hint, mode, cur) = match f {
            LoginField::Email => ("setup_email", l10n::login::email(), l10n::login::email(), InputMode::Text, self.t_email.clone()),
            LoginField::Name => ("setup_name", l10n::login::username(), l10n::login::username(), InputMode::Text, self.t_name.clone()),
            LoginField::Pwd => ("setup_pwd", l10n::login::password(), l10n::login::password(), InputMode::Password, self.t_pwd.clone()),
            LoginField::Code => ("setup_code", l10n::login::email_code(), l10n::login::email_code(), InputMode::Text, self.t_code.clone()),
        };
        prpr::scene::request_input(
            id,
            inputbox::InputBox::new()
                .title(title)
                .prompt(hint)
                .mode(mode)
                .default_text(&cur),
        );
    }

    /// iOS：把原生弹窗返回的文本写回对应字段
    #[cfg(target_os = "ios")]
    fn apply_ios_input(&mut self) {
        while let Some((id, text)) = prpr::scene::take_input() {
            let field = match id.as_str() {
                "setup_email" => LoginField::Email,
                "setup_name" => LoginField::Name,
                "setup_pwd" => LoginField::Pwd,
                "setup_code" => LoginField::Code,
                _ => continue,
            };
            *self.field_mut(field) = text;
        }
    }

    fn finish_editing(&mut self) {
        if self.active.take().is_some() {
            unsafe { get_internal_gl() }.quad_context.show_keyboard(false);
        }
    }

    fn field_mut(&mut self, f: LoginField) -> &mut String {
        match f {
            LoginField::Email => &mut self.t_email,
            LoginField::Name => &mut self.t_name,
            LoginField::Pwd => &mut self.t_pwd,
            LoginField::Code => &mut self.t_code,
        }
    }

    fn field_display(&self, f: LoginField) -> String {
        let raw = match f {
            LoginField::Email => &self.t_email,
            LoginField::Name => &self.t_name,
            LoginField::Pwd => &self.t_pwd,
            LoginField::Code => &self.t_code,
        };
        let shown = if f == LoginField::Pwd {
            "*".repeat(raw.chars().count())
        } else {
            raw.clone()
        };
        // Windows 上光标由原生输入点回显（draw_caret_and_selection），文字里不再拼 "|"
        if self.active == Some(f) && !cfg!(target_os = "windows") {
            format!("{shown}|")
        } else {
            shown
        }
    }

    fn update_typing(&mut self) {
        let Some(f) = self.active else { return };
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        if ctrl && is_key_pressed(KeyCode::A) && !self.field_mut(f).is_empty() {
            #[cfg(target_os = "windows")]
            crate::native_edit::select_all(native_field(f));
            return;
        }
        #[cfg(target_os = "windows")]
        {
            // Windows：字符/退格/粘贴走系统 EDIT，这里只接回车收尾
            if crate::native_edit::enter_pressed() {
                self.finish_editing();
            }
            return;
        }
        #[cfg(not(target_os = "windows"))]
        {
            let mut batch = String::new();
            loop {
                match get_char_pressed() {
                    None => break,
                    Some(c) => {
                        if c == '\r' || c == '\n' {
                            self.finish_editing();
                            return;
                        }
                        if c == '\u{8}' || c == '\u{7f}' || c.is_control() {
                            continue;
                        }
                        batch.push(c);
                    }
                }
            }
            if !batch.is_empty() {
                let text = self.field_mut(f);
                for c in batch.chars().rev() {
                    text.push(c);
                }
            }
            if is_key_pressed(KeyCode::Backspace) {
                self.field_mut(f).pop();
            }
        }
    }

    /// 本帧画出来的字段 → 原生输入点同步（键盘、选区、光标）
    #[cfg(target_os = "windows")]
    fn update_native_inputs(&mut self) {
        use crate::native_edit as ne;
        ne::begin_frame();
        let visible = std::mem::take(&mut self.native_visible);
        for id in visible.iter().copied() {
            let masked = id == "setup_pwd";
            let focus = self.active.map(|f| native_field(f) == id).unwrap_or(false);
            let text = match id {
                "setup_email" => &mut self.t_email,
                "setup_name" => &mut self.t_name,
                "setup_pwd" => &mut self.t_pwd,
                "setup_code" => &mut self.t_code,
                _ => continue,
            };
            ne::edit(id, text, focus, masked, false);
        }
        self.native_visible = visible;
        ne::end_frame();
    }

    fn mark_dirty(&mut self, t: f32) {
        self.save_time = t;
    }

    fn goto(&mut self, t: f32, step: Step) {
        self.finish_editing();
        self.in_reg = false;
        self.step = step;
        if step == Step::Login {
            self.ensure_login(t);
        }
    }

    fn step_next(&mut self, t: f32) {
        let i = self.step.index();
        if i + 1 < Step::ALL.len() {
            self.goto(t, Step::ALL[i + 1]);
            return;
        }
        {
            let data = get_data_mut();
            data.initial_setup_done = true;
            data.has_chosen_language = true;
        }
        let _ = save_data();
        self.pending = Some(NextScene::Replace(Box::new(StartupLoadingScene::new(self.fallback.clone()))));
    }
}

impl Scene for SetupScene {
    fn enter(&mut self, tm: &mut TimeManager, _target: Option<RenderTarget>) -> Result<()> {
        if self.enter_time.is_nan() {
            self.enter_time = tm.now() as f32;
        }
        Ok(())
    }

    fn touch(&mut self, tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        let t = tm.now() as f32;

        if self.perf_btn.top_touch(touch, t) {
            return Ok(true);
        }

        if self.step == Step::Language {
            if self.lang_scroll.touch(touch, t) {
                return Ok(true);
            }
            // 只认列表可视区内的点击，避免溢出部分压到底部按钮
            if self.lang_scroll.contains(touch) {
                for (i, btn) in self.lang_btns.iter_mut().enumerate() {
                    if btn.touch(touch, t) {
                        self.lang_selected = i;
                        let data = get_data_mut();
                        data.language = Some(LANG_IDENTS[i].to_string());
                        data.has_chosen_language = true;
                        sync_data();
                        self.mark_dirty(t);
                        return Ok(true);
                    }
                }
            }
        }

        if self.next_btn.touch(touch, t) {
            self.step_next(t);
            return Ok(true);
        }

        match self.step {
            Step::Language => {}
            Step::Login => {
                if get_data().me.is_some() {
                    return Ok(false);
                }
                if self.input_email.touch(touch, t) {
                    self.activate(LoginField::Email, t);
                    return Ok(true);
                }
                if self.input_pwd.touch(touch, t) {
                    self.activate(LoginField::Pwd, t);
                    return Ok(true);
                }
                if self.in_reg {
                    if self.input_name.touch(touch, t) {
                        self.activate(LoginField::Name, t);
                        return Ok(true);
                    }
                    if self.input_code.touch(touch, t) {
                        self.activate(LoginField::Code, t);
                        return Ok(true);
                    }
                    if self.btn_code.touch(touch, t) {
                        self.send_code();
                        return Ok(true);
                    }
                    if self.btn_back.touch(touch, t) {
                        self.finish_editing();
                        self.in_reg = false;
                        return Ok(true);
                    }
                    if self.btn_reg.touch(touch, t) {
                        self.submit_register(t);
                        return Ok(true);
                    }
                } else {
                    if self.btn_skip.touch(touch, t) {
                        self.finish_editing();
                        self.step_next(t);
                        return Ok(true);
                    }
                    if self.btn_reg.touch(touch, t) {
                        self.finish_editing();
                        self.in_reg = true;
                        return Ok(true);
                    }
                    if self.btn_login.touch(touch, t) {
                        self.submit_login(t);
                        return Ok(true);
                    }
                }
            }
            Step::Volume => {
                let config = &mut get_data_mut().config;
                if self.music_slider.touch(touch, t, &mut config.volume_music).is_some() {
                    self.mark_dirty(t);
                    return Ok(true);
                }
                if self.sfx_slider.touch(touch, t, &mut config.volume_sfx).is_some() {
                    self.mark_dirty(t);
                    return Ok(true);
                }
                let old = config.volume_bgm;
                if self.bgm_slider.touch(touch, t, &mut config.volume_bgm).is_some() {
                    if (config.volume_bgm - old).abs() > 0.001 {
                        BGM_VOLUME_UPDATED.store(true, Ordering::Relaxed);
                    }
                    self.mark_dirty(t);
                    return Ok(true);
                }
            }
            Step::General => {
                {
                    let config = &mut get_data_mut().config;
                    if self.offset_slider.touch(touch, t, &mut config.offset).is_some() {
                        self.mark_dirty(t);
                        return Ok(true);
                    }
                }
                if self.perf_btn.touch(touch, t) {
                    return Ok(true);
                }
                if self.motion_btn.touch(touch, t) {
                    let data = get_data_mut();
                    data.prefer_reduced_motion ^= true;
                    PREFER_REDUCED_MOTION.store(data.prefer_reduced_motion, Ordering::Relaxed);
                    self.mark_dirty(t);
                    return Ok(true);
                }
            }
            Step::Finish => {
                if self.tutorial_btn.touch(touch, t) {
                    get_data_mut().play_tutorial ^= true;
                    self.mark_dirty(t);
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn update(&mut self, tm: &mut TimeManager) -> Result<()> {
        let t = tm.now() as f32;
        if self.enter_time.is_nan() {
            self.enter_time = t;
        }
        self.lang_scroll.update(t);
        // 语言变了就重建性能档位选项（否则选项还是切语言之前的旧文本）
        let lang_now = get_data().language.clone();
        if lang_now != self.perf_lang {
            let sel = self.perf_btn.selected();
            self.perf_btn.set_options(l10n::settings::perf_tiers());
            self.perf_btn.set_selected(sel);
            self.perf_lang = lang_now;
        }
        self.perf_btn.update(t);
        self.update_typing();
        #[cfg(target_os = "ios")]
        self.apply_ios_input();
        #[cfg(target_os = "windows")]
        self.update_native_inputs();

        if let Some(login) = &mut self.login {
            login.update(t)?;
        }

        // 注册页「获取验证码」的回执：成功弹服务端那句，失败弹错误
        if let Some(task) = &mut self.code_task {
            if let Some(res) = task.take() {
                self.code_task = None;
                match res {
                    Ok(msg) if !msg.is_empty() => {
                        show_message(msg);
                    }
                    Ok(_) => {
                        show_message(crate::tr!("验证码已发送").to_owned());
                    }
                    Err(err) => prpr::scene::show_error(err),
                }
            }
        }

        // 玩家点了登录/注册且已经成功 → 直接翻到下一页
        if self.pending_login && get_data().me.is_some() {
            self.pending_login = false;
            self.t_pwd.clear();
            self.step_next(t);
            return Ok(());
        }

        if self.active.is_none() && get_data().me.is_some() && !self.t_pwd.is_empty() {
            self.t_pwd.clear();
        }

        if self.perf_btn.changed() {
            get_data_mut().config.performance = self.perf_btn.selected().min(5) as u8;
            self.mark_dirty(t);
        }

        if self.save_time.is_finite() && t > self.save_time + SAVE_DELAY {
            let _ = save_data();
            self.save_time = f32::INFINITY;
        }
        Ok(())
    }

    fn render(&mut self, tm: &mut TimeManager, ui: &mut Ui) -> Result<()> {
        let t = tm.now() as f32;
        if self.enter_time.is_nan() {
            self.enter_time = t;
        }
        #[cfg(target_os = "windows")]
        self.native_visible.clear();

        // 背景：直接复用主页那块底板（左侧主图 + 右侧半圆黑场/TriGrid 穹顶 + 飘动粒子），
        // 引导页看上去就是「主页之上盖了一层」，不再是另一套配色。
        self.backdrop
            .draw(ui, splash_ui::key_art().as_ref(), macroquad::time::get_time() as f32, 1.0);

        let alpha = ((t - self.enter_time) / FADE_IN).clamp(0., 1.);
        ui.alpha(alpha, |ui| {
            Self::title(ui, &self.step.title());
            match self.step {
                Step::Language => self.render_lang(ui, t),
                Step::Login => self.render_login(ui, t),
                Step::Volume => self.render_volume(ui, t),
                Step::General => self.render_general(ui, t),
                Step::Finish => self.render_finish(ui, t),
            }
        });

        self.perf_btn.render_top(ui, t, 1.);

        {
            use once_cell::sync::Lazy;
            use std::sync::atomic::{AtomicU32, Ordering};
            static SHOT: Lazy<Option<String>> = Lazy::new(|| std::env::var("PHIRA_SHOT").ok());
            static N: AtomicU32 = AtomicU32::new(0);
            if let Some(path) = SHOT.as_ref() {
                if N.fetch_add(1, Ordering::Relaxed) % 300 == 0 {
                    macroquad::texture::get_screen_data().export_png(path);
                }
            }
        }
        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        self.pending.take().unwrap_or_default()
    }
}

mod l10n {
    pub(crate) mod login {
        prpr_l10n::tl_file!("login" tll);

        pub(crate) fn select_language() -> String {
            tll!("startup-select-language").into_owned()
        }

        pub(crate) fn login() -> String {
            tll!("login").into_owned()
        }

        pub(crate) fn email() -> String {
            tll!("email").into_owned()
        }

        pub(crate) fn username() -> String {
            tll!("username").into_owned()
        }

        pub(crate) fn password() -> String {
            tll!("password").into_owned()
        }

        pub(crate) fn register() -> String {
            tll!("register").into_owned()
        }

        pub(crate) fn email_code() -> String {
            tll!("email-code").into_owned()
        }

        pub(crate) fn send_code() -> String {
            tll!("send-code").into_owned()
        }

        pub(crate) fn logged_in() -> String {
            tll!("action-success", "action" => "login")
        }
    }

    pub(crate) mod settings {
        prpr_l10n::tl_file!("settings" tsl);

        pub(crate) fn audio() -> String {
            tsl!("audio").into_owned()
        }

        pub(crate) fn general() -> String {
            tsl!("general").into_owned()
        }

        pub(crate) fn music() -> String {
            tsl!("item-music").into_owned()
        }

        pub(crate) fn sfx() -> String {
            tsl!("item-sfx").into_owned()
        }

        pub(crate) fn bgm() -> String {
            tsl!("item-bgm").into_owned()
        }

        pub(crate) fn cali() -> String {
            tsl!("item-cali").into_owned()
        }

        pub(crate) fn perf() -> String {
            tsl!("item-perf").into_owned()
        }

        pub(crate) fn perf_tiers() -> Vec<String> {
            vec![
                tsl!("item-perf-off").into_owned(),
                tsl!("item-perf-light").into_owned(),
                tsl!("item-perf-medium").into_owned(),
                tsl!("item-perf-full").into_owned(),
                tsl!("item-perf-ultra").into_owned(),
                tsl!("item-perf-custom").into_owned(),
            ]
        }

        pub(crate) fn reduced_motion() -> String {
            tsl!("item-prefer-reduced-motion").into_owned()
        }

        pub(crate) fn tutorial() -> String {
            tsl!("tutorial").into_owned()
        }
    }

    pub(crate) mod common {
        prpr_l10n::tl_file!("common" tcl);

        #[allow(dead_code)]
        pub(crate) fn confirm() -> String {
            tcl!("confirm").into_owned()
        }
    }

    pub(crate) mod home {
        prpr_l10n::tl_file!("home" thl);

        pub(crate) fn not_logged_in() -> String {
            thl!("not-logged-in").into_owned()
        }
    }

    pub(crate) mod library {
        prpr_l10n::tl_file!("library" tyl);

        pub(crate) fn next_page() -> String {
            tyl!("next-page").into_owned()
        }

        #[allow(dead_code)]
        pub(crate) fn prev_page() -> String {
            tyl!("prev-page").into_owned()
        }
    }
}
