prpr_l10n::tl_file!("home");
use super::{
    load_font_with_cksum, set_bold_font, AchievementPage, CharacterPage, FnfModPage, LibraryPage, MinigamePage,
    NextPage, Page, PhiScorePage, PhigrosLibraryPage, ResPackPage, SFader, SettingsPage, SharedState,
    BOLD_FONT_CKSUM,
};
use super::message::MessagePage;
use crate::{
    anim::Anim,
    client::{recv_raw, Client, LoginParams, User, UserManager},
    dir, get_data, get_data_mut,
    hot_update,
    icons::Icons,
    login::Login,
    save_data,
    scene::{check_read_tos_and_policy, ChapterScene, ProfileScene, JUST_LOADED_TOS},
    sync_data,
    threed::ThreeD,
};
use ::rand::{random, thread_rng, Rng};
use anyhow::{bail, Context, Result};
use chrono::NaiveDate;
use image::DynamicImage;
use macroquad::prelude::*;
use prpr::{
    ext::{open_url, poll_future, semi_black, semi_white, LocalTask, RectExt, SafeTexture, ScaleType, BLACK_TEXTURE},
    info::ChartInfo,
    scene::{show_error, show_message, NextScene},
    task::Task,
    ui::{button_hit, clip_rounded_rect, DRectButton, Dialog, FontArc, Scroll, Ui},
};
use reqwest::StatusCode;
use serde::Deserialize;
use std::{
    borrow::Cow,
    sync::{atomic::Ordering, Arc},
};
use tap::Tap;
use tracing::{info, warn};

const BOARD_SWITCH_TIME: f32 = 4.;
const BOARD_TRANSIT_TIME: f32 = 1.2;

/// 主页菜单统一斜切量（相对按钮高度）
const MENU_SKEW: f32 = 0.26;

/// 长按「设置」以外的全部主页按钮多久触发强制重置主页布局（秒）
const LAYOUT_RESET_HOLD: f32 = 0.5;

/// 斜切矩形（上边右移 sk），与设置页/结算页同一套语言
fn fill_para(ui: &mut Ui, r: Rect, sk: f32, color: Color) {
    fill_band(ui, r, sk, 0., 1., color);
}

/// 斜切矩形里横向 [from, to] 那一条（用于按钮右端的白条）
fn fill_band(ui: &mut Ui, r: Rect, sk: f32, from: f32, to: f32, color: Color) {
    use lyon::math::point;
    let xa = r.x + r.w * from;
    let xb = r.x + r.w * to;
    let mut b = lyon::path::Path::builder();
    b.begin(point(xa + sk, r.y));
    b.line_to(point(xb + sk, r.y));
    b.line_to(point(xb, r.bottom()));
    b.line_to(point(xa, r.bottom()));
    b.end(true);
    ui.fill_path(&b.build(), color);
}

fn stroke_para(ui: &mut Ui, r: Rect, sk: f32, width: f32, color: Color) {
    use lyon::math::point;
    let mut b = lyon::path::Path::builder();
    b.begin(point(r.x + sk, r.y));
    b.line_to(point(r.right() + sk, r.y));
    b.line_to(point(r.right(), r.bottom()));
    b.line_to(point(r.x, r.bottom()));
    b.end(true);
    ui.stroke_path(&b.build(), width, color);
}


/// 主页菜单按钮：主按钮白底黑字，次按钮黑底白字 + 右端白条
fn draw_menu_button(ui: &mut Ui, r: Rect, sk: f32, primary: bool) {
    if primary {
        fill_para(ui, r, sk, WHITE);
    } else {
        fill_para(ui, r, sk, Color::new(0.035, 0.037, 0.046, 0.88));
        stroke_para(ui, r, sk, 0.0012, semi_white(0.16));
        fill_band(ui, r, sk, 0.955, 1.0, WHITE);
    }
}

type BoldFontUpdateTask = Task<Result<Option<(FontArc, String)>>>;

#[derive(Deserialize)]
struct Version {
    version: semver::Version,
    date: NaiveDate,
    description: String,
    url: String,
    /// PV 服热更新包的 sha256（官方接口没有这个字段，缺省即可）
    #[serde(default)]
    sha256: Option<String>,
}

pub struct HomePage {
    icons: Arc<Icons>,

    btn_play: DRectButton,
    btn_respack: DRectButton,
    btn_settings: DRectButton,
    btn_user: DRectButton,
    btn_message: DRectButton,
    btn_achievements: DRectButton,
    /// 小游戏入口（图标行下面的细长条）
    btn_minigame: DRectButton,
    /// 查分入口（小游戏左边的细长条）
    btn_score: DRectButton,
    /// FNF 模组管理入口（第三行、小游戏左边）
    btn_mods: DRectButton,
    btn_chapter: DRectButton,
    /// 「设置」以外的全部主页按钮同时按住 的计时起点（有一个没按住就清空）
    layout_reset_since: Option<f32>,
    /// 这次全按已经触发过重置：等手指松开前不重复触发，并且抬手不算点击
    layout_reset_swallow: bool,

    next_page: Option<NextPage>,
    next_page_task: LocalTask<Result<NextPage>>,
    /// 章节按钮异步加载 Remember 章节场景
    chapter_scene_task: LocalTask<Result<ChapterScene>>,

    login: Login,
    update_task: Option<Task<Result<User>>>,

    need_back: bool,
    sf: SFader,
    enter_time: f32,

    board_task: Option<Task<Result<Option<DynamicImage>>>>,
    board_last_time: f32,
    board_last: Option<String>,
    board_tex_last: Option<SafeTexture>,
    board_tex: Option<SafeTexture>,
    board_dir: bool,

    has_new_task: Option<Task<Result<bool>>>,
    has_new: bool,

    check_update_task: Option<Task<Result<Option<Version>>>>,
    /// 玩家点「更新」后正在下载/应用热更新（Windows 上成功时会直接重启进程）
    hot_update_task: Option<Task<Result<()>>>,
    check_bold_font_update_task: Option<BoldFontUpdateTask>,

    btn_play_3d: ThreeD,

    /// 已加载的本地插件列表
    plugins: Vec<crate::plugin::Plugin>,

    /// 主页角色立绘（贴图 + 缓存键）与加载任务
    char_tex: Option<(String, SafeTexture)>,
    char_task: Option<Task<Result<(String, DynamicImage)>>>,
    /// 加载失败的缓存键（避免每帧重试）
    char_fail: Option<String>,
    /// 角色详情展开进度（0 = 主页，1 = Phira 原版角色信息卡）
    char_screen_p: Anim<f32>,
    char_btn: DRectButton,
    char_edit_btn: DRectButton,
    char_scroll: Scroll,
    char_cached_size: f32,
    char_cached_key: String,


    #[cfg(feature = "hykb")]
    beian_btn: RectButton,
}

impl HomePage {
    pub async fn new() -> Result<Self> {
        // 旧存档兼容：1.3.31 之前没有 local_account 标记，先探测一次
        Client::migrate_local_account_flag().await;
        // 账号列表里的 local 标记（老存档没有这个字段，会把 PV 号当官方号）
        Client::migrate_saved_accounts_local().await;
        let update_task = if get_data().config.offline_mode {
            None
        } else if let Some(u) = &get_data().me {
            // PV 服账号只刷新 PV 服会话；绝不能拿这个 id 去查 Phira 官方用户表
            let local = get_data().local_account;
            let uid = u.id;
            if !local {
                UserManager::request(uid);
            }
            Some(Task::new(async move {
                if local {
                    return Client::get_me_local().await;
                }
                Client::login(LoginParams::RefreshToken {
                    token: &get_data().tokens.as_ref().unwrap().1,
                })
                .await?;
                let me = Client::get_me().await?;
                #[cfg(feature = "hykb")]
                crate::obtain_hykb_credential_silent().await?.ok_or_err()?;
                Ok(me)
            }))
        } else {
            None
        };

        let flavor = match load_file("flavor").await.map(String::from_utf8) {
            Ok(Ok(flavor)) => flavor.trim().to_owned(),
            _ => "none".to_owned(),
        };

        let icons = Arc::new(Icons::new().await?);
        let res = Self {
            icons: Arc::clone(&icons),

            btn_play: DRectButton::new().with_delta(-0.01),
            btn_respack: DRectButton::new().with_delta(-0.004).with_elevation(0.).no_sound(),
            btn_settings: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_user: DRectButton::new().with_delta(-0.003).without_shrink(),
            btn_message: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_achievements: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_minigame: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_score: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_mods: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_chapter: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            layout_reset_since: None,
            layout_reset_swallow: false,

            next_page: None,
            next_page_task: None,
            chapter_scene_task: None,

            login: Login::new(icons),
            update_task,

            need_back: false,
            sf: SFader::new(),
            enter_time: f32::NAN,

            board_task: None,
            board_last_time: f32::NEG_INFINITY,
            board_last: None,
            plugins: crate::plugin::load_plugins(),
            char_tex: None,
            char_task: None,
            char_fail: None,
            char_screen_p: if std::env::var_os("PHIRA_HOME_CARD").is_some() {
                Anim::new(1.)
            } else {
                Anim::new(0.)
            },
            char_btn: DRectButton::new().with_delta(-0.004).with_elevation(0.).no_sound(),
            char_edit_btn: DRectButton::new().with_delta(-0.004).with_elevation(0.).no_sound(),
            char_scroll: Scroll::new().use_clip(prpr::ui::ClipType::Clip),
            char_cached_size: 0.,
            char_cached_key: String::new(),
            board_tex_last: None,
            board_tex: None,
            board_dir: false,

            has_new_task: None,
            has_new: false,

            check_update_task: Some(Task::new(async move {
                // 版本检查改指向 PV 服（官方接口只会劝你装回官方 Phira）
                Ok(recv_raw(
                    Client::get_to(crate::score_upload::UPLOAD_BASE, "/check-update").query(&[
                        ("version", env!("CARGO_PKG_VERSION")),
                        ("flavor", flavor.as_str()),
                        ("platform", hot_update::PLATFORM),
                    ]),
                )
                .await?
                .json()
                .await?)
            })),
            hot_update_task: None,
            check_bold_font_update_task: {                let cksum = BOLD_FONT_CKSUM.with(|it| it.borrow().clone());
                Some(Task::new(async move {
                    let resp = Client::get("/font-bold")
                        .query(&[("cksum", cksum)])
                        .query(&[("new_bold_font", "true")])
                        .send()
                        .await?;
                    if resp.status() == StatusCode::NOT_MODIFIED {
                        info!("bold font not modified");
                        return Ok(None);
                    }
                    if !resp.status().is_success() {
                        let status = resp.status().as_str().to_owned();
                        let text = resp.text().await.context("failed to receive text")?;
                        if let Ok(what) = serde_json::from_str::<serde_json::Value>(&text) {
                            if let Some(detail) = what["error"].as_str() {
                                bail!("request failed ({status}): {detail}");
                            }
                        }
                        bail!("request failed ({status}): {text}");
                    }
                    info!("downloading new bold font");
                    let bytes = resp.bytes().await?;
                    std::fs::write(dir::bold_font_path()?, &bytes).context("failed to save font")?;
                    Ok(Some(load_font_with_cksum(bytes.to_vec())?))
                }))
            },

            btn_play_3d: ThreeD::new().tap_mut(|it| {
                it.anchor = vec2(0.3, 0.);
                it.angle = 0.2;
                it.sync();
            }),

            #[cfg(feature = "hykb")]
            beian_btn: RectButton::new(),
        };

        Ok(res)
    }

    fn fetch_has_new(&mut self) {
        if get_data().config.offline_mode || get_data().me.is_none() {
            self.has_new_task = None;
            self.has_new = false;
            return;
        }
        let time = get_data().message_check_time.unwrap_or_default();
        // PV 服账号：红点看自建服的公告；官方账号走官方接口
        if get_data().local_account {
            self.has_new_task = Some(Task::new(async move {
                Ok(Client::has_new_local_message(time).await.unwrap_or(false))
            }));
            return;
        }
        if get_data().tokens.is_none() {
            self.has_new_task = None;
            self.has_new = false;
            return;
        }
        self.has_new_task = Some(Task::new(async move {
            #[derive(Deserialize)]
            struct Resp {
                has: bool,
            }
            let resp: Resp = recv_raw(Client::get("/message/has_new").query(&[("checked", time)]))
                .await?
                .json()
                .await?;
            Ok(resp.has)
        }));
    }

    fn appear(&self, rt: f32, delay: f32, duration: f32) -> f32 {
        if self.enter_time.is_nan() || get_data().prefer_reduced_motion {
            return 1.;
        }
        let p = ((rt - self.enter_time - delay) / duration).clamp(0., 1.);
        1. - (1. - p).powi(3)
    }

    fn render_home(&mut self, ui: &mut Ui, s: &mut SharedState) {
        let t = s.t;
        let rt = s.rt;
        let p = self.appear(rt, 0.0, 0.26);

        // ==== Phira 原版角色层 ====
        // 立绘铺满左侧；点一下滑出原版那张 3D 信息卡（char_screen_p 0→1）
        let cp = self.char_screen_p.now(rt);
        let ch = get_data().character.clone();
        s.render_fader(ui, |ui| {
            let art = crate::character::art_rect(ui, ch.as_ref(), cp);
            if let Some((_, tex)) = &self.char_tex {
                ui.fill_rect(ui.screen_rect(), (**tex, art, ScaleType::CropCenter, WHITE));
            } else if ch.is_none() {
                // 无角色：留一个非常淡的加号提示这里可以点
                let cx = art.center().x;
                let cy = art.center().y;
                let a = semi_white(0.16);
                ui.fill_rect(Rect::new(cx - 0.0008, cy - 0.045, 0.0016, 0.09), a);
                ui.fill_rect(Rect::new(cx - 0.045, cy - 0.0008, 0.09, 0.0016), a);
            }
            self.char_btn.inner.set(ui, crate::character::base_rect(ui, cp));

            if cp > 1e-5 {
                let height = 0.8 - ((prpr::ext::screen_aspect() - 16. / 9.) * 0.2).min(0.2);
                let card = Rect::new(0.16, (-height - height * cp) / 4., 0.6, height);
                let mat = crate::threed::ThreeD::build(vec2(0., 0.), card, 0.12);
                let gl = unsafe { get_internal_gl() }.quad_gl;
                gl.push_model_matrix(mat);

                ui.alpha(cp, |ui| {
                    let mut r = Rect::new(card.x, card.y + 0.14, card.w, card.h - 0.14);
                    ui.fill_rect(r, semi_black(0.3));
                    ui.fill_rect(Rect::new(r.x, r.y, 0.01, r.h), WHITE);

                    // 原版这里是 change-char 标签，这里换成「编辑」
                    {
                        let mut l = ui.text(crate::tr!("编辑")).pos(r.x + 0.01, r.bottom() + 0.015).size(0.3);
                        let ir = l.measure().feather(0.007);
                        l.ui.fill_rect(ir, semi_black(0.2));
                        self.char_edit_btn.inner.set(l.ui, ir);
                        l.draw();
                    }

                    // 卡右下角的大号半透明名字
                    if let Some(c) = &ch {
                        let pad = 0.01;
                        let key = c.key();
                        let mut t2 = ui
                            .text(c.display_name())
                            .pos(r.right() - pad, r.bottom() - pad)
                            .anchor(1., 1.)
                            .color(semi_white(0.2));
                        if self.char_cached_key != key || self.char_cached_size < 1e-6 {
                            let mut initial = 2.;
                            loop {
                                t2 = t2.size(initial);
                                if t2.measure().w < r.w * 0.7 || initial < 0.2 {
                                    break;
                                }
                                initial *= 0.95;
                            }
                            self.char_cached_size = initial;
                            self.char_cached_key = key;
                        } else {
                            t2 = t2.size(self.char_cached_size);
                        }
                        t2.draw();
                    }

                    r.x += 0.01;
                    r.w -= 0.01;
                    self.char_scroll.size((r.w, r.h));
                    let intro = ch.as_ref().map(|c| c.display_intro().to_owned()).unwrap_or_default();
                    ui.scope(|ui| {
                        ui.dx(r.x);
                        ui.dy(r.y);
                        let ow = r.w;
                        self.char_scroll.render(ui, |ui| {
                            let inner = Rect::new(0., 0., r.w, r.h).feather(-0.03);
                            let rr = ui
                                .text(&intro)
                                .pos(inner.x, inner.y)
                                .max_width(inner.w)
                                .multiline()
                                .size(0.4)
                                .color(semi_white(0.86))
                                .draw();
                            (ow, rr.h + 0.1)
                        });
                    });
                });

                // 卡左边的大名字 + Artist / Designer（跟着 3D 一起斜）
                if let Some(c) = &ch {
                    let nr = Rect::new(card.x, card.y, 0.4, 0.12);
                    ui.alpha(cp, |ui| {
                        let r = ui
                            .text(c.display_name())
                            .pos(nr.x + (1. - cp) * 0.12 + 0.01, nr.center().y)
                            .anchor(0., 0.5)
                            .size(1.4)
                            .max_width(1.0)
                            .draw_using(&prpr::core::BOLD_FONT);
                        let off = 0.01;
                        ui.text(format!("Artist: {}", c.artist()))
                            .pos(r.right() + (1. - cp) * 0.1 + 0.02, r.bottom() + off - 0.03)
                            .anchor(0., 1.)
                            .size(0.34)
                            .color(semi_white(0.7))
                            .draw();
                        ui.text(format!("Designer: {}", c.designer()))
                            .pos(r.right() + (1. - cp) * 0.1 + 0.016, r.bottom() + off)
                            .anchor(0., 1.)
                            .size(0.34)
                            .color(semi_white(0.7))
                            .draw();
                    });
                }

                gl.pop_model_matrix();
            }
        });

        // 角色详情展开时主页内容淡出（与原版一致）
        ui.alpha(1. - cp, |ui| {
        // 字标：起手就是开屏那一份（居中、大号），点进主页后收到左上角变小。
        // 起始位置/字号必须和开屏完全一致，切换那一刻才不会跳。
        let e = self.appear(rt, 0.0, 0.5);
        let legacy = get_data().config.legacy_ui;
        s.render_fader(ui, |ui| {
            let size0 = if cfg!(target_os = "ios") { 1.28 } else { 1.50 };
            let size1 = if cfg!(target_os = "ios") { 0.52 } else { 0.58 };
            let cx0 = crate::splash_ui::sx(crate::splash_ui::CONTENT_CX);
            if legacy {
                // ==== 老 UI（1.3.3PRO 之前）====
                // 字标就停在开屏原位，不缩到左上角。
                crate::splash_ui::draw_logo(ui, cx0, -0.02, size0, 1.0);
                return;
            }
            let x_from = cx0 - crate::splash_ui::logo_width(ui, size0) * 0.5;
            let x_to = -0.945;
            let y_from = -0.02;
            let y_to = -ui.top + 0.090;
            let size = size0 + (size1 - size0) * e;
            let x = x_from + (x_to - x_from) * e;
            let cy = y_from + (y_to - y_from) * e;
            crate::splash_ui::draw_logo_left_aligned(ui, x, cy, size, 1.0);
        });

        // 菜单列：与字标同宽，右端和字标右缘对齐
        let x0 = crate::splash_ui::sx(0.620);
        let x1 = crate::splash_ui::sx(0.940);
        // 字标缩到左上角后，菜单回到竖直居中，并且从下方滑上来；
        // 老 UI 则固定在字标下方（1.3.3PRO 之前的位置），不滑入。
        let e_menu = self.appear(rt, 0.06, 0.42);
        let menu_top = if legacy { 0.112 } else { -0.05 + (1. - e_menu) * 0.22 };

        // ==== 游玩（主按钮）====
        // 右侧对齐线（红线）：斜边斜率 = MENU_SKEW，从「游玩」右上角往下延伸。
        // 每块的右边缘都落在这条线上——不越线，也不留缝。
        let h_play = if legacy { 0.135 } else { 0.125 };
        let line_x = x1 + h_play * MENU_SKEW; // 红线在 menu_top 处的 x
        let line_at = |y: f32| line_x - (y - menu_top) * MENU_SKEW;
        // 矩形的右边界：让它的斜边（右上角→右下角）正好压在这条红线上
        let right_of = |y: f32, h: f32| line_at(y) - h * MENU_SKEW;
        let r_play = Rect::new(x0, menu_top, right_of(menu_top, h_play) - x0, h_play);
        // HUD 自定义：主页「游玩」主按钮（可移动 / 缩放）
        let r_play = prpr::hud::slot_or(ui, "home", "play", prpr::hud::Cap(true, true, true), r_play);
        s.render_fader(ui, |ui| {
            ui.alpha(p, |ui| {
                // 斜切按钮的命中区跟可见的平行四边形一致（否则右上角看得见点不到）
                let sk = r_play.h * MENU_SKEW;
                self.btn_play.build_para(ui, t, r_play, sk, |ui, _| {
                    draw_menu_button(ui, r_play, sk, true);
                    let dark = Color::new(0.06, 0.06, 0.08, 1.);
                    ui.text(tl!("play"))
                        .pos(r_play.x + 0.052 + sk * 0.5, r_play.center().y)
                        .anchor(0., 0.5)
                        .size(0.52)
                        .color(dark)
                        .draw();

                });
            });
        });

        // ==== 第二行：查分 + 消息 / 成就 / 资源包 / 设置（同一行，右端对齐）====
        let btn = 0.088;
        let gap = 0.024;
        let row_y = r_play.bottom() + if legacy { 0.042 } else { 0.015 };
        // 右角对齐：每块都按自己的斜切量往回让，右上角统一落在 line_x 上；
        // 老 UI 保持 1.3.3PRO 之前的算法，右端点直接落在 x1。
        let score_w = 0.11;
        let r_set = Rect::new(if legacy { x1 - btn } else { right_of(row_y, btn) - btn }, row_y, btn, btn);
        let r_res = Rect::new(r_set.x - gap - btn, row_y, btn, btn);
        let r_ach = Rect::new(r_res.x - gap - btn, row_y, btn, btn);
        let r_msg = Rect::new(r_ach.x - gap - btn, row_y, btn, btn);
        let r_score = Rect::new(r_msg.x - gap - score_w, row_y, score_w, btn);
        // HUD 自定义：消息 / 成就 / 资源包 / 设置 四个图标按钮
        let r_msg = prpr::hud::slot_or(ui, "home", "msg", prpr::hud::Cap(true, true, true), r_msg);
        let r_ach = prpr::hud::slot_or(ui, "home", "achievements", prpr::hud::Cap(true, true, true), r_ach);
        let r_res = prpr::hud::slot_or(ui, "home", "respack", prpr::hud::Cap(true, true, true), r_res);
        let r_set = prpr::hud::slot_or(ui, "home", "settings", prpr::hud::Cap(true, true, true), r_set);
        s.render_fader(ui, |ui| {
            ui.alpha(p, |ui| {
                let mut draw_icon = |ui: &mut Ui, r: Rect, tex: &SafeTexture, dot: bool, frac: f32| {
                    let sk = r.h * MENU_SKEW;
                    fill_para(ui, r, sk, Color::new(0.035, 0.037, 0.046, 0.88));
                    stroke_para(ui, r, sk, 0.0012, semi_white(0.16));
                    fill_band(ui, r, sk, 0.955, 1.0, WHITE);
                    // 按贴图原始宽高比缩放：ScaleType::Fit 会直接拉伸填满矩形，
                    // 图标贴图是 51x41 / 45x41 这种非正方形，硬拉会被压扁变形。
                    // frac 逐图标微调：资源包(1.24 宽高比)和设置(1.10)本来就比消息(1.02)显大。
                    let ar = tex.width() / tex.height();
                    let avail_w = r.w * frac;
                    let avail_h = r.h * frac;
                    let (iw, ih) = if ar >= 1. {
                        (avail_w, avail_w / ar)
                    } else {
                        (avail_h * ar, avail_h)
                    };
                    let icx = r.center().x + sk * 0.5;
                    let icy = r.center().y;
                    let ir = Rect::new(icx - iw * 0.5, icy - ih * 0.5, iw, ih);
                    ui.fill_rect(ir, (**tex, ir, ScaleType::CropCenter, WHITE));
                    if dot {
                        let d = Rect::new(ir.right() - 0.006, ir.y - 0.010, 0.026, 0.026);
                        ui.fill_path(&d.rounded(0.013), RED);
                    }
                };
                let sk_icon = |r: Rect| r.h * MENU_SKEW;
                let (sk_msg, sk_ach, sk_res, sk_set) = (sk_icon(r_msg), sk_icon(r_ach), sk_icon(r_res), sk_icon(r_set));
                self.btn_message.build_para(ui, t, r_msg, sk_msg, |ui, _| {
                    draw_icon(ui, r_msg, &self.icons.msg, self.has_new, 0.46);
                });
                self.btn_achievements.build_para(ui, t, r_ach, sk_ach, |ui, _| {
                    draw_icon(ui, r_ach, &self.icons.achievements, false, 0.42);
                });
                self.btn_respack.build_para(ui, t, r_res, sk_res, |ui, _| {
                    draw_icon(ui, r_res, &self.icons.respack, false, 0.38);
                });
                self.btn_settings.build_para(ui, t, r_set, sk_set, |ui, _| {
                    draw_icon(ui, r_set, &self.icons.settings, false, 0.36);
                });

                // ==== 查分 + 小游戏（老 UI 下不存在这两行）====
                if !legacy {
                // ==== 查分（第二行最左，和四个图标同一行，右端同样压在 x1 上）====
                let r_score = prpr::hud::slot_or(ui, "home", "score", prpr::hud::Cap(true, true, true), r_score);
                self.btn_score.build_para(ui, t, r_score, r_score.h * MENU_SKEW, |ui, _| {
                    let sk = r_score.h * MENU_SKEW;
                    fill_para(ui, r_score, sk, Color::new(0.035, 0.037, 0.046, 0.88));
                    stroke_para(ui, r_score, sk, 0.0012, semi_white(0.16));
                    ui.text("查分")
                        .pos(r_score.center().x + sk * 0.5, r_score.center().y)
                        .anchor(0.5, 0.5)
                        .size(0.28)
                        .color(semi_white(0.8))
                        .draw();
                });

                // ==== 小游戏（第三行，细长条，右边缘压红线）====
                // 课题模式入口已移到谱面库页内（顶部「课题模式」条），主页不再保留入口
                let sub_h = 0.07;
                let sub_w = 0.2;
                let mini_y = row_y + btn + 0.015;
                let r_mini = Rect::new(right_of(mini_y, sub_h) - sub_w, mini_y, sub_w, sub_h);
                let r_mini = prpr::hud::slot_or(ui, "home", "minigame", prpr::hud::Cap(true, true, true), r_mini);
                self.btn_minigame.build_para(ui, t, r_mini, r_mini.h * MENU_SKEW, |ui, _| {
                    let sk = r_mini.h * MENU_SKEW;
                    fill_para(ui, r_mini, sk, Color::new(0.035, 0.037, 0.046, 0.88));
                    stroke_para(ui, r_mini, sk, 0.0012, semi_white(0.16));
                    ui.text("小游戏")
                        .pos(r_mini.center().x + sk * 0.5, r_mini.center().y)
                        .anchor(0.5, 0.5)
                        .size(0.28)
                        .color(semi_white(0.8))
                        .draw();
                });

                // ==== FNF 模组管理（第三行，小游戏左边，同款细长条）====
                let r_mods = Rect::new(r_mini.x - 0.015 - sub_w, mini_y, sub_w, sub_h);
                let r_mods = prpr::hud::slot_or(ui, "home", "fnfmods", prpr::hud::Cap(true, true, true), r_mods);
                self.btn_mods.build_para(ui, t, r_mods, r_mods.h * MENU_SKEW, |ui, _| {
                    let sk = r_mods.h * MENU_SKEW;
                    fill_para(ui, r_mods, sk, Color::new(0.035, 0.037, 0.046, 0.88));
                    stroke_para(ui, r_mods, sk, 0.0012, semi_white(0.16));
                    ui.text("模组管理")
                        .pos(r_mods.center().x + sk * 0.5, r_mods.center().y)
                        .anchor(0.5, 0.5)
                        .size(0.28)
                        .color(semi_white(0.8))
                        .draw();
                });
                }
            });
        });
        });
    }

    /// 主页上除「设置」以外的全部按钮（老 UI 没有小游戏 / 查分 / 用户条，按当前 UI 过滤）。
    fn layout_reset_buttons(&self) -> impl Iterator<Item = &DRectButton> + '_ {
        let legacy = get_data().config.legacy_ui;
        [
            &self.btn_play,
            &self.btn_respack,
            &self.btn_message,
            &self.btn_achievements,
            &self.btn_minigame,
            &self.btn_mods,
            &self.btn_score,
            &self.btn_user,
        ]
        .into_iter()
        .take(if legacy { 4 } else { 8 })
    }

    /// 除「设置」外的全部主页按钮是否正被同时按住。
    fn layout_reset_all_pressed(&self) -> bool {
        self.layout_reset_buttons().all(|b| b.inner.touching())
    }

    /// 除「设置」外的主页按钮里是否还有正被按住的。
    fn layout_reset_any_pressed(&self) -> bool {
        self.layout_reset_buttons().any(|b| b.inner.touching())
    }

    /// 取消这些按钮已捕获的按压：长按触发重置后，抬手不能再当普通点击。
    fn cancel_layout_reset_buttons(&mut self) {
        for b in [
            &mut self.btn_play,
            &mut self.btn_respack,
            &mut self.btn_message,
            &mut self.btn_achievements,
            &mut self.btn_minigame,
            &mut self.btn_mods,
            &mut self.btn_score,
            &mut self.btn_user,
        ] {
            b.inner.cancel();
        }
    }

    /// 强制把主页 HUD 布局恢复默认：清掉 hud.json 里的 home 页并立刻写盘。
    fn reset_home_layout(&mut self) {
        prpr::hud::reset(Some("home"));
        if let Err(err) = prpr::hud::save() {
            warn!(?err, "failed to save hud layout");
        }
        button_hit();
        show_message("主页布局已重置").ok();
    }
}

impl Page for HomePage {
    fn label(&self) -> Cow<'static, str> {
        "".into()
    }

    fn enter(&mut self, s: &mut SharedState) -> Result<()> {
        if self.need_back {
            self.sf.enter(s.t);
            self.need_back = false;
        }
        if self.enter_time.is_nan() {
            self.enter_time = s.rt;
        }
        self.fetch_has_new();
        Ok(())
    }

    fn on_back_pressed(&mut self, s: &mut SharedState) -> bool {
        if self.char_screen_p.now(s.rt) > 0.5 {
            self.char_screen_p.goto(0., s.rt, 0.5);
            return true;
        }
        false
    }

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        let legacy = get_data().config.legacy_ui;
        if self.sf.transiting() {
            return Ok(true);
        }
        #[cfg(feature = "hykb")]
        if self.update_task.is_some() {
            return Ok(true);
        }
        let t = s.t;
        // 「全部按钮一起长按」已触发重置的这次手势：抬手一律吞掉并取消所有按压，
        // 不能让它再被当成普通点击跳进对应页面。
        if self.layout_reset_swallow && matches!(touch.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.cancel_layout_reset_buttons();
            return Ok(true);
        }
        if self.login.touch(touch, s.t) {
            return Ok(true);
        }
        let cp = self.char_screen_p.now(s.rt);
        if cp > 0.5 {
            // 角色详情语义下只响应简介滚动、「编辑」和收起
            if self.char_scroll.touch(touch, t) {
                return Ok(true);
            }
            if self.char_edit_btn.touch(touch, t) {
                self.next_page = Some(NextPage::Overlay(Box::new(CharacterPage::new())));
                return Ok(true);
            }
            if self.char_btn.touch(touch, t) && !self.char_screen_p.transiting(s.rt) {
                self.char_screen_p.goto(0., s.rt, 0.5);
                return Ok(true);
            }
            return Ok(false);
        }
        self.btn_play_3d.touch(touch, t);
        // 角色位：有角色就滑出原版角色详情，没角色直接给选角色页
        if self.char_btn.touch(touch, t) && !self.char_screen_p.transiting(s.rt) {
            if get_data().character.is_some() {
                self.char_screen_p.goto(1., s.rt, 0.5);
            } else {
                self.next_page = Some(NextPage::Overlay(Box::new(CharacterPage::new())));
            }
            return Ok(true);
        }
        if self.btn_play.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(LibraryPage::new(Arc::clone(&self.icons), s.icons.clone())?)));
            return Ok(true);
        }

        if self.btn_respack.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(ResPackPage::new(Arc::clone(&self.icons))?)));
            return Ok(true);
        }
        if self.btn_settings.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(SettingsPage::new(self.icons.icon.clone(), self.icons.lang.clone()))));
            return Ok(true);
        }
        if self.btn_message.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(MessagePage::new(
                Arc::clone(&self.icons),
                s.icons.clone(),
            ))));
            return Ok(true);
        }
        if self.btn_achievements.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(AchievementPage::new()?)));
            return Ok(true);
        }
        if !legacy && self.btn_minigame.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(MinigamePage::new(Arc::clone(&self.icons)))));
            return Ok(true);
        }
        if !legacy && self.btn_mods.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(FnfModPage::new())));
            return Ok(true);
        }
        if !legacy && self.btn_score.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(PhiScorePage::new())));
            return Ok(true);
        }
        // 章节按钮已注释（2026-10-05，插件功能改造），不再响应点击
        // if self.btn_chapter.touch(touch, t) {
        //     if get_data().config.home_chapter_button_show {
        //         let icons = Arc::clone(&self.icons);
        //         let rank_icons = s.icons.clone();
        //         // 点击章节直接进入 Remember 章节（不再经过谱面合集页）
        //         self.chapter_scene_task = Some(Box::pin(async move {
        //             ChapterScene::new("remember".to_owned(), icons, rank_icons, BLACK_TEXTURE.clone()).await
        //         }));
        //     }
        //     return Ok(true);
        // }
    if !legacy && self.btn_user.touch(touch, t) {
        if let Some(me) = &get_data().me {
            self.need_back = true;
            self.sf.goto(t, ProfileScene::new(me.id, self.icons.user.clone(), s.icons.clone(), false));
        } else {
            self.login.enter(t);
        }
        return Ok(true);
    }
    #[cfg(feature = "hykb")]
    if self.beian_btn.touch(touch) {
        let _ = open_url("https://beian.miit.gov.cn/#/home");
        return Ok(true);
    }

    Ok(false)
}

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        // 主页除「设置」外的全部按钮同时按住满 0.5 秒 → 强制重置主页布局（同一次全按只触发一次）
        if self.layout_reset_swallow {
            // 已触发：等所有手指松开（按钮都不再被按住）才解禁下一次
            if !self.layout_reset_any_pressed() {
                self.layout_reset_swallow = false;
            }
        } else if self.layout_reset_all_pressed() {
            let since = *self.layout_reset_since.get_or_insert(t);
            if t - since >= LAYOUT_RESET_HOLD {
                self.layout_reset_since = None;
                self.layout_reset_swallow = true;
                self.reset_home_layout();
            }
        } else {
            self.layout_reset_since = None;
        }
        #[cfg(feature = "hykb")]
        if get_data().me.is_none() {
            self.login.force(t);
        }
        self.login.update(t)?;

        // 角色立绘贴图：角色 / 立绘 / 重置位置换了就重新解码
        let want = get_data().character.as_ref().map(|it| it.key());
        match (&want, &self.char_tex) {
            (Some(key), Some((cur, _))) if cur == key => {}
            (Some(key), _) => {
                if self.char_task.is_none() && self.char_fail.as_ref() != Some(key) {
                    let c = get_data().character.clone().unwrap();
                    self.char_task = Some(Task::new(async move { Ok((c.key(), c.load_illust()?)) }));
                }
            }
            (None, Some(_)) => self.char_tex = None,
            (None, None) => {}
        }
        if let Some(task) = &mut self.char_task {
            if let Some(res) = task.take() {
                match res {
                    Ok((key, img)) => {
                        self.char_tex = Some((key, img.into()));
                        self.char_fail = None;
                    }
                    Err(err) => {
                        warn!(?err, "failed to load character illustration");
                        self.char_fail = want.clone();
                    }
                }
                self.char_task = None;
            }
        }


        // 章节页面异步加载完成后切换
        if let Some(task) = &mut self.next_page_task {
            if let Some(res) = poll_future(task.as_mut()) {
                self.next_page = Some(res?);
                self.next_page_task = None;
            }
        }

        // 章节页面异步加载完成后再切换场景
        if let Some(task) = &mut self.chapter_scene_task {
            if let Some(res) = poll_future(task.as_mut()) {
                let scene = res?;
                self.sf.goto(t, scene);
                self.chapter_scene_task = None;
            }
        }

        if let Some(task) = &mut self.update_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => {
                        if format!("{err:?}").contains("invalid token") {
                            get_data_mut().me = None;
                            get_data_mut().tokens = None;
                            get_data_mut().local_account = false;
                            let _ = save_data();
                            sync_data();
                        }
                        show_error(err.context(tl!("failed-to-update") + "\n" + tl!("note-try-login-again")));
                    }
                    Ok(val) => {
                        get_data_mut().me = Some(val);
                        save_data()?;
                    }
                }
                self.update_task = None;
            }
        }
        if self.board_task.is_none() && t - self.board_last_time > BOARD_SWITCH_TIME {
            let charts = &get_data().charts;
            let last_index = self
                .board_last
                .as_ref()
                .and_then(|path| charts.iter().position(|it| &it.local_path == path));
            if charts.is_empty() || (charts.len() == 1 && last_index.is_some()) {
                self.board_task = Some(Task::new(async move { Ok(None) }));
            } else {
                let mut index = thread_rng().gen_range(0..(charts.len() - last_index.is_some() as usize));
                if last_index.is_some_and(|it| it <= index) {
                    index += 1;
                }
                let path = charts[index].local_path.clone();
                let dir = prpr::dir::Dir::new(format!("{}/{}", dir::charts()?, path))?;
                self.board_last = Some(path);
                self.board_task = Some(Task::new(async move {
                    let info: ChartInfo = serde_yaml::from_reader(dir.open("info.yml")?)?;
                    let bytes = dir.read(info.illustration)?;
                    Ok(Some(image::load_from_memory(&bytes)?))
                }));
            }
        }
        if let Some(task) = &mut self.board_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => {
                        warn!(?err, "failed to load illustration for board");
                    }
                    Ok(image) => {
                        if let Some(image) = image {
                            let tex: SafeTexture = image.into();
                            self.board_tex_last = self.board_tex.replace(tex);
                            self.board_dir = random();
                        }
                    }
                }
                self.board_last_time = t;
                self.board_task = None;
            }
        }
        if let Some(task) = &mut self.has_new_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => {
                        warn!("fail to load has new {:?}", err);
                    }
                    Ok(has) => {
                        self.has_new = has;
                    }
                }
                self.has_new_task = None;
            }
        }
        if let Some(task) = &mut self.check_update_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => {
                        warn!("fail to check update {:?}", err);
                    }
                    Ok(Some(ver)) => {
                        if get_data().ignored_version.as_ref().is_none_or(|it| it < &ver.version) {
                            let url = ver.url.clone();
                            let sha256 = ver.sha256.clone();
                            Dialog::plain(
                                tl!("update", "version" => ver.version.to_string()),
                                tl!("update-desc", "date" => ver.date.to_string(), "desc" => ver.description),
                            )
                            .buttons(vec![
                                tl!("cancel").into_owned(),
                                tl!("update-ignore").into_owned(),
                                tl!("update-go").into_owned(),
                            ])
                            .listener(move |_dialog, pos| {
                                match pos {
                                    1 => {
                                        get_data_mut().ignored_version = Some(ver.version.clone());
                                        let _ = save_data();
                                    }
                                    2 => {
                                        if cfg!(target_os = "windows") {
                                            // 热更新：后台下载整包 → 解压 → 等本进程退出后覆盖并重启
                                            hot_update::request(url.clone(), sha256.clone());
                                        } else {
                                            // 移动端不能自替换，交给浏览器下载安装包
                                            let _ = open_url(&url);
                                        }
                                    }
                                    _ => {}
                                }
                                false
                            })
                            .show();
                        }
                    }
                    _ => {}
                }
                self.check_update_task = None;
            }
        }
        // 热更新：玩家点过「更新」就起任务下载，Windows 上成功后进程会自己重启
        if self.hot_update_task.is_none() {
            if let Some((url, sha256)) = hot_update::take_pending() {
                self.hot_update_task = Some(Task::new(async move {
                    hot_update::download_and_apply(&url, sha256.as_deref()).await
                }));
            }
        }
        if let Some(task) = &mut self.hot_update_task {
            if let Some(res) = task.take() {
                self.hot_update_task = None;
                if let Err(err) = res {
                    warn!("hot update failed: {err:?}");
                    Dialog::plain("更新失败", format!("{err:#}"))
                        .buttons(vec![tl!("confirm").into_owned()])
                        .show();
                }
            }
        }
        if let Some(task) = &mut self.check_bold_font_update_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => {
                        warn!("fail to check bold font update {:?}", err);
                    }
                    Ok(None) => {}
                    Ok(Some(parsed)) => {
                        info!(cksum = parsed.1, "new bold font");
                        set_bold_font(parsed);
                    }
                }
                self.check_bold_font_update_task = None;
            }
        }
        if JUST_LOADED_TOS.fetch_and(false, Ordering::Relaxed) {
            check_read_tos_and_policy(true, true);
        }

        Ok(())
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        let rtime = s.rt;

        // 删掉切进主页时的向上移动画（Fader 页面滑动），仅保留淡入
        let old_distance = s.fader.distance;
        if s.fader.transiting() {
            s.fader.distance = 0.;
        }

        self.render_home(ui, s);

        // 老 UI（1.3.3PRO 之前）没有右上角用户条
        let legacy = get_data().config.legacy_ui;
        if !legacy {
        // 入场：跟结算页同一条曲线 (1 - ran)^3，从右侧滑入，只动 x 不缩放
        let e_user = ((rtime - 0.1) / 1.2).clamp(0., 1.);
        let dx_user = (1. - e_user).powi(3) * 2.;
        let p_user = ((rtime - 0.1) / 0.3).clamp(0., 1.);

        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_user);
                ui.alpha(p_user, |ui| {
                    // ==== 用户信息：照抄结算页那套（黑底条 + 名字 + 斜切头像 + 白色 RKS 条）====
                    let slope = prpr::ext::PARALLELOGRAM_SLOPE;
                    let panel = Rect::new(1. - 0.28, -ui.top + 0.03, 0.35, 0.1);
                    let bar_c = Color::new(0., 0., 0., 1.); // 纯黑底
                    // 头像沿用结算页尺寸：比主条高（上下各露出 0.01），宽高比按 cover 裁切
                    let av_h = 0.12;
                    let av_w = 0.223;
                    let av = Rect::new(1. - 0.21 - av_w / 2., panel.center().y - av_h / 2., av_w, av_h);
                    let sub = Rect::new(1. - 0.13, panel.center().y + 0.01, 0.12, 0.03);
                    self.btn_user.build(ui, t, panel, |ui, _| {
                        // 名字底条：名字长的时候整条往左延；右端按「上边右端」的约定压进头像底下。
                        // 注意 draw_parallelogram 的 rect.right() 是上边右端，右下角还要减 高度×斜率。
                        // 未登录也照样铺这条底，不然「未登录」三个字是直接浮在立绘上的。
                        let name_right = av.left() - 0.01;
                        let (label, label_size) = match &get_data().me {
                            Some(me) => (me.name.clone(), 0.54),
                            None => (tl!("not-logged-in").to_string(), 0.5),
                        };
                        let mut t0 = ui.text(&label).pos(name_right, panel.center().y).anchor(1., 0.5).size(label_size);
                        let text_w = t0.measure().w;
                        drop(t0);
                        let bar_x = name_right - text_w - panel.h * slope - 0.01;
                        let bar_right = av.left() + av.h * slope + 0.02;
                        prpr::ext::draw_parallelogram(
                            Rect::new(bar_x, panel.y, bar_right - bar_x, panel.h),
                            None,
                            bar_c,
                            false,
                        );
                        prpr::ext::draw_parallelogram(panel, None, bar_c, false);
                        // 白色 RKS 条 + 黑字
                        prpr::ext::draw_parallelogram(sub, None, WHITE, false);
                        if let Some(me) = &get_data().me {
                            prpr::ext::draw_text_aligned(
                                ui,
                                &format!("{:.2}", me.rks),
                                sub.center().x,
                                sub.center().y,
                                (0.5, 0.5),
                                0.37,
                                Color::new(0., 0., 0., 1.),
                            );
                        }
                        // 头像（斜切贴图）：PV 服账号优先用服务器上存的自定义头像，
                        // 没设过或还在下载就先用默认图标；官方账号照旧走官方接口。
                        let tex = if get_data().local_account {
                            match get_data().me.as_ref().and_then(|it| it.pv_avatar.as_deref()) {
                                Some(path) => match UserManager::pv_avatar(path) {
                                    Some(Ok(tex)) => Ok(Some(tex)),
                                    _ => Err(self.icons.user.clone()),
                                },
                                None => Err(self.icons.user.clone()),
                            }
                        } else {
                            get_data()
                                .me
                                .as_ref()
                                .map(|user| UserManager::opt_avatar(user.id, &self.icons.user))
                                .unwrap_or(Err(self.icons.user.clone()))
                        };
                        let tex: Option<SafeTexture> = match tex {
                            Ok(v) => v,
                            Err(fb) => Some(fb),
                        };
                        if let Some(tex) = tex {
                            // 跟结算页 draw_illustration(cover) 一样：按目标宽高比裁源图，不拉伸
                            let tex_ratio = tex.width() / tex.height();
                            let rect_ratio = av.w / av.h;
                            let tex_rect = if tex_ratio > rect_ratio {
                                let new_w = rect_ratio / tex_ratio;
                                Rect::new((1. - new_w) / 2., 0., new_w, 1.)
                            } else {
                                let new_h = tex_ratio / rect_ratio;
                                Rect::new(0., (1. - new_h) / 2., 1., new_h)
                            };
                            prpr::ext::draw_parallelogram(av, Some((*tex, tex_rect)), WHITE, true);
                        }
                        // 名字 / 未登录
                        let label_color = if get_data().me.is_some() { WHITE } else { semi_white(0.8) };
                        prpr::ext::draw_text_aligned(ui, &label, name_right, panel.center().y, (1., 0.5), label_size, label_color);
                        // 课题牌子：头像右侧、RKS 上方（与结算页同一套坐标与尺寸，原版素材当底板）。
                        // 还没拿到牌子时就是白色 + 0。
                        {
                            // 登录 PV 服账号时以账号牌子为准：服务器给的是 0 就显示白色 0，
                            // 不再被本地 config 里上一块牌子（哪怕是别的号留下的）盖住。
                            let data = get_data();
                            let (badge_color, badge_rank) = match data.me.as_ref() {
                                Some(me) if data.local_account => (me.challenge_color, me.challenge_rank),
                                _ => data.config.challenge_badge(),
                            };
                            // 数字 0 = 还没牌子：强制白色 0（服务器下发的 0 也是白 0）
                            let badge_color = if badge_rank == 0 {
                                prpr::config::ChallengeModeColor::White
                            } else {
                                badge_color
                            };
                            let idx = badge_color.index().min(5);
                            let tex = &self.icons.rank_icons[idx];
                            let ct = (1. - 0.1 + 0.043, panel.center().y - 0.034 + 0.02);
                            let (bw, bh) = (0.09 * tex.width() / 78., 0.04 * tex.height() / 38.);
                            let r = Rect::new(ct.0 - bw / 2., ct.1 - bh / 2., bw, bh);
                            ui.fill_rect(r, (**tex, r, ScaleType::Fit, WHITE));
                            let c = r.center();
                            ui.text(badge_rank.to_string())
                                .pos(c.x, c.y)
                                .anchor(0.5, 1.)
                                .size(0.46)
                                .color(WHITE)
                                .draw();
                        }
                    });
                });
            });

            #[cfg(feature = "hykb")]
            {
                let r = ui.screen_rect();
                let r = ui
                    .text("备案号：闽ICP备18008307号-64A")
                    .pos(r.x + 0.02, r.bottom() - 0.03)
                    .size(0.5)
                    .anchor(0., 1.)
                    .draw();
                self.beian_btn.set(ui, r);
            }
        });
        }

        self.login.render(ui, t);
        #[cfg(feature = "hykb")]
        if self.update_task.is_some() {
            ui.full_loading_simple(t);
        }
        self.sf.render(ui, t);

        s.fader.distance = old_distance;
        Ok(())
    }

    fn next_page(&mut self) -> NextPage {
        self.next_page.take().unwrap_or_default()
    }

    fn next_scene(&mut self, s: &mut SharedState) -> NextScene {
        self.sf.next_scene(s.t).unwrap_or_default()
    }
}