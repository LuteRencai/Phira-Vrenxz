prpr_l10n::tl_file!("home");
use super::{
    load_font_with_cksum, set_bold_font, AchievementPage, LibraryPage, NextPage, Page, ResPackPage, SFader, SettingsPage, SharedState,
    BOLD_FONT_CKSUM,
};
use super::message::MessagePage;
use crate::{
    client::{recv_raw, Client, LoginParams, User, UserManager},
    dir, get_data, get_data_mut,
    icons::Icons,
    login::Login,
    save_data,
    scene::{check_read_tos_and_policy, ProfileScene, JUST_LOADED_TOS},
    sync_data,
    threed::ThreeD,
};
use ::rand::{random, thread_rng, Rng};
use anyhow::{bail, Context, Result};
use chrono::NaiveDate;
use image::DynamicImage;
use macroquad::prelude::*;
use prpr::{
    ext::{open_url, semi_black, semi_white, RectExt, SafeTexture, ScaleType},
    info::ChartInfo,
    scene::{show_error, NextScene},
    task::Task,
    ui::{clip_rounded_rect, DRectButton, Dialog, FontArc, Ui},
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

type BoldFontUpdateTask = Task<Result<Option<(FontArc, String)>>>;

#[derive(Deserialize)]
struct Version {
    version: semver::Version,
    date: NaiveDate,
    description: String,
    url: String,
    /// PV 服热更新包的 sha256（官方接口没有，缺省即可）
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
    // 1.3.3PRO 新功能入口（1.3.2 原版主页没有这三项）
    btn_score: DRectButton,
    btn_minigame: DRectButton,
    btn_challenge: DRectButton,

    next_page: Option<NextPage>,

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
    /// 玩家点「更新」后的下载/应用任务（Windows 上成功会直接重启）
    hot_update_task: Option<Task<Result<()>>>,
    check_bold_font_update_task: Option<BoldFontUpdateTask>,

    btn_play_3d: ThreeD,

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
            btn_user: DRectButton::new().with_delta(-0.003),
            btn_message: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_achievements: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_score: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_minigame: DRectButton::new().with_delta(-0.004).with_elevation(0.),
            btn_challenge: DRectButton::new().with_delta(-0.004).with_elevation(0.),

            next_page: None,

            login: Login::new(icons),
            update_task,

            need_back: false,
            sf: SFader::new(),
            enter_time: f32::NAN,

            board_task: None,
            board_last_time: f32::NEG_INFINITY,
            board_last: None,
            board_tex_last: None,
            board_tex: None,
            board_dir: false,

            has_new_task: None,
            has_new: false,

            check_update_task: Some(Task::new(async move {
                // 旧版主页也一样问 PV 服，别再去官方查版本
                Ok(recv_raw(
                    Client::get_to(crate::score_upload::UPLOAD_BASE, "/check-update").query(&[
                        ("version", env!("CARGO_PKG_VERSION")),
                        ("flavor", flavor.as_str()),
                        ("platform", crate::hot_update::PLATFORM),
                    ]),
                )
                .await?
                .json()
                .await?)
            })),
            hot_update_task: None,
            check_bold_font_update_task: {
                let cksum = BOLD_FONT_CKSUM.with(|it| it.borrow().clone());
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
        if get_data().config.offline_mode || get_data().me.is_none() || get_data().tokens.is_none() {
            self.has_new_task = None;
            self.has_new = false;
            return;
        }
        let time = get_data().message_check_time.unwrap_or_default();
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

        let pad = 0.04;

        // 先计算各按钮的出现动画参数(x/y 偏移 + 透明度)
        let p_play = self.appear(rt, 0.0, 0.28);
        let p_msg = self.appear(rt, 0.0, 0.26);
        let p_set = self.appear(rt, 0.0, 0.26);
        let p_res = self.appear(rt, 0.0, 0.26);
        let (dx_play, dy_play) = (-0.22 * (1. - p_play), 0.06 * (1. - p_play));
        let (dx_msg, dy_msg) = (-0.22 * (1. - p_msg), 0.05 * (1. - p_msg));
        let (dx_set, dy_set) = (0.18 * (1. - p_set), 0.05 * (1. - p_set));
        let (dx_res, dy_res) = (0.18 * (1. - p_res), 0.05 * (1. - p_res));

        let config = &get_data().config;
        let r = Rect::new(-0.83 + config.home_play_offset_x, -0.33 + config.home_play_offset_y, 0.83, 0.45);
        let mat = self.btn_play_3d.now(ui, r, t);
        ui.with_gl(mat, |ui| {
            s.render_fader(ui, |ui| {
                ui.scope(|ui| {
                    ui.dx(dx_play);
                    ui.dy(dy_play);
                    ui.alpha(p_play, |ui| {
                        let rad = self.btn_play.config.radius;
                        self.btn_play.render_shadow(ui, r, t, |ui, path| {
                            ui.fill_path(&path, semi_black(0.4));
                            if let Some(cur) = &self.board_tex {
                                let p = (t - self.board_last_time) / BOARD_TRANSIT_TIME;
                                if p > 1. {
                                    self.board_tex_last = None;
                                    ui.fill_path(&path, (**cur, r));
                                } else if let Some(last) = &self.board_tex_last {
                                    let (cur, last) = if self.board_dir { (last, cur) } else { (cur, last) };
                                    let p = 1. - (1. - p).powi(3);
                                    let p = if self.board_dir { 1. - p } else { p };
                                    clip_rounded_rect(ui, r, rad, |ui| {
                                        let mut nr = r;
                                        nr.h = r.h * (1. - p);
                                        ui.fill_rect(nr, (**last, nr));

                                        nr.h = r.h * p;
                                        nr.y = r.bottom() - nr.h;
                                        ui.fill_rect(nr, (**cur, nr));
                                    });
                                } else {
                                    ui.fill_path(&path, (**cur, r, ScaleType::CropCenter, semi_white(p)));
                                }
                            }
                            ui.fill_path(&path, (semi_black(0.7), (r.x, r.y), Color::default(), (r.x + 0.6, r.y)));
                            ui.text(tl!("play")).pos(r.x + pad, r.y + pad).draw();
                        });
                    });
                });
            });
        });

        let btn_size = 0.12;
        let margin = 0.055;
        let bottom_y = ui.top - btn_size - margin + config.home_menu_offset_y;

        let right_x = 0.95 - btn_size * 2.0 - 0.02 + config.home_menu_offset_x;

        let r_res = Rect::new(right_x, bottom_y, btn_size, btn_size);
        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_res);
                ui.dy(dy_res);
                ui.alpha(p_res, |ui| {
                    self.btn_respack.render_shadow(ui, r_res, t, |ui, path| {
                        ui.fill_path(&path, semi_black(0.2));
                        let ir = r_res.feather(-0.026);
                        ui.fill_rect(ir, (*self.icons.respack, ir, ScaleType::Fit));
                    });
                });
            });
        });

        let r_set = Rect::new(r_res.right() + 0.02, bottom_y, btn_size, btn_size);
        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_set);
                ui.dy(dy_set);
                ui.alpha(p_set, |ui| {
                    self.btn_settings.render_shadow(ui, r_set, t, |ui, path| {
                        ui.fill_path(&path, semi_black(0.2));
                        let ir = r_set.feather(-0.026);
                        ui.fill_rect(ir, (*self.icons.settings, ir, ScaleType::Fit));
                    });
                });
            });
        });

        let left_x = -0.95 + config.home_menu_offset_x;

        let r_msg = Rect::new(left_x, bottom_y, btn_size, btn_size);
        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_msg);
                ui.dy(dy_msg);
                ui.alpha(p_msg, |ui| {
                    self.btn_message.render_shadow(ui, r_msg, t, |ui, path| {
                        ui.fill_path(&path, semi_black(0.2));
                        let ir = r_msg.feather(-0.02);
                        ui.fill_rect(ir, (*self.icons.msg, ir, ScaleType::Fit));
                        if self.has_new {
                            let dot = Rect::new(ir.right() - 0.025, ir.y - 0.015, 0.035, 0.035);
                            ui.fill_path(&dot.rounded(0.0175), RED);
                        }
                    });
                });
            });
        });

        let r_ach = Rect::new(r_msg.right() + 0.02, bottom_y, btn_size, btn_size);
        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_msg);
                ui.dy(dy_msg);
                ui.alpha(p_msg, |ui| {
                    self.btn_achievements.render_shadow(ui, r_ach, t, |ui, path| {
                        ui.fill_path(&path, semi_black(0.2));
                        let ir = r_ach.feather(-0.02);
                        ui.fill_rect(ir, (*self.icons.achievements, ir, ScaleType::Fit));
                    });
                });
            });
        });

        // ==== 1.3.3PRO 新功能入口（查分 / 小游戏 / 课题）====
        // 1.3.2 原版主页只有游玩、消息、成就、资源包、设置，这里在图标行上方
        // 补一行胶囊按钮，样式沿用原版深色半透明块，点击后进入新版对应页面。
        let pill_h = 0.085;
        let pill_gap = 0.02;
        // 挂在「游玩」卡片正下方，左边缘与卡片对齐（原先是屏幕居中、悬在中间）
        let pill_y = r.bottom() + 0.03;
        let pill_w = [0.16f32, 0.21, 0.16];
        let mut pill_x = r.x + 0.02;
        let r_score = Rect::new(pill_x, pill_y, pill_w[0], pill_h);
        pill_x += pill_w[0] + pill_gap;
        let r_minigame = Rect::new(pill_x, pill_y, pill_w[1], pill_h);
        pill_x += pill_w[1] + pill_gap;
        let r_challenge = Rect::new(pill_x, pill_y, pill_w[2], pill_h);

        // 与图标行同一套出现动画
        fn render_pill(ui: &mut Ui, t: f32, btn: &mut DRectButton, r: Rect, label: &str) {
            btn.render_shadow(ui, r, t, |ui, path| {
                ui.fill_path(&path, semi_black(0.2));
                ui.text(label)
                    .pos(r.center().x, r.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.32)
                    .draw();
            });
        }

        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_msg);
                ui.dy(dy_msg);
                ui.alpha(p_msg, |ui| {
                    render_pill(ui, t, &mut self.btn_score, r_score, "查分");
                });
            });
        });
        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_msg);
                ui.dy(dy_msg);
                ui.alpha(p_msg, |ui| {
                    render_pill(ui, t, &mut self.btn_minigame, r_minigame, "小游戏");
                });
            });
        });
        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_msg);
                ui.dy(dy_msg);
                ui.alpha(p_msg, |ui| {
                    render_pill(ui, t, &mut self.btn_challenge, r_challenge, "课题");
                });
            });
        });
    }
}

impl Page for HomePage {
    fn label(&self) -> Cow<'static, str> {
        "PHIRA-VRENXZ".into()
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

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        if self.sf.transiting() {
            return Ok(true);
        }
        #[cfg(feature = "hykb")]
        if self.update_task.is_some() {
            return Ok(true);
        }
        let t = s.t;
        if self.login.touch(touch, s.t) {
            return Ok(true);
        }
        self.btn_play_3d.touch(touch, t);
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
        // 1.3.3PRO 新功能入口：直接进入新版页面
        if self.btn_score.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(crate::page::PhiScorePage::new())));
            return Ok(true);
        }
        if self.btn_minigame.touch(touch, t) {
            self.next_page = Some(NextPage::Overlay(Box::new(crate::page::MinigamePage::new(Arc::clone(
                &self.icons,
            )))));
            return Ok(true);
        }
        if self.btn_challenge.touch(touch, t) {
            let mut all = s.charts_local.clone();
            all.extend(s.charts_builtin.iter().cloned());
            self.next_page = Some(NextPage::Overlay(Box::new(crate::page::ChallengePage::new(
                Arc::clone(&self.icons),
                all,
            )?)));
            return Ok(true);
        }
    if self.btn_user.touch(touch, t) {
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
        #[cfg(feature = "hykb")]
        if get_data().me.is_none() {
            self.login.force(t);
        }
        self.login.update(t)?;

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
                                            crate::hot_update::request(url.clone(), sha256.clone());
                                        } else {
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
            if let Some((url, sha256)) = crate::hot_update::take_pending() {
                self.hot_update_task = Some(Task::new(async move {
                    crate::hot_update::download_and_apply(&url, sha256.as_deref()).await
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

        let p_user = self.appear(rtime, 0.0, 0.26);
        let (dx_user, dy_user) = (0.18 * (1. - p_user), -0.05 * (1. - p_user));

        s.render_fader(ui, |ui| {
            ui.scope(|ui| {
                ui.dx(dx_user);
                ui.dy(dy_user);
                ui.alpha(p_user, |ui| {
                    let rad = 0.056;
                    let ct = (0.92, -ui.top + 0.08);
                    self.btn_user.config.radius = rad;
                    let r = Rect::new(ct.0, ct.1, 0., 0.).feather(rad);
                    self.btn_user.build(ui, t, r, |ui, _| {
                        ui.avatar(
                            ct.0,
                            ct.1,
                            r.w / 2.,
                            t,
                            // PV 服账号没有官方头像，用默认图标，别按 id 去官方拉
                            if get_data().local_account {
                                Err(self.icons.user.clone())
                            } else {
                                get_data()
                                    .me
                                    .as_ref()
                                    .map(|user| UserManager::opt_avatar(user.id, &self.icons.user))
                                    .unwrap_or(Err(self.icons.user.clone()))
                            },
                        );
                    });
                    let rtx = ct.0 - rad - 0.02;
                    if let Some(me) = &get_data().me {
                        ui.text(&me.name).pos(rtx, r.center().y + 0.002).anchor(1., 1.).size(0.6).draw();
                        ui.text(format!("RKS {:.2}", me.rks))
                            .pos(rtx, r.center().y + 0.008)
                            .anchor(1., 0.)
                            .size(0.4)
                            .color(semi_white(0.6))
                            .draw();
                    } else {
                        ui.text(tl!("not-logged-in"))
                            .pos(rtx, r.center().y)
                            .anchor(1., 0.5)
                            .no_baseline()
                            .size(0.6)
                            .draw();
                    }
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
