//! FNF 模组管理页：扫描 `data/fnf_mods/` 下的 FNF 模组，列出模组的歌曲与难度，
//! 导入 zip 模组、打开模组文件夹、刷新，点「开始游戏」进入 FNF 4K 定轨场景。
//!
//! 模组目录约定：
//! - `data/fnf_mods/<模组>/`：FNF 模组根目录（含 `data/`、`songs/`、`images/`、`sounds/`、`characters/`、`stages/`）
//! - `data/fnf_mods/_base/`：可选的原版公共素材（模组缺 UI / 音符 / 音效资源时兜底）

use super::{NextPage, Page, SharedState};
use crate::fnf::{
    mods::{self, FnfModInfo},
    play::{prepare_scene, PlayRequest},
};
use anyhow::{anyhow, Context, Result};
use macroquad::prelude::*;
use prpr::{
    core::BOLD_FONT,
    ext::{semi_black, semi_white, RectExt},
    scene::{show_error, show_message},
    ui::{ClipType, DRectButton, Scroll, Ui},
};
use std::{borrow::Cow, fs, path::Path};

const ROW_H: f32 = 0.105;
const ROW_GAP: f32 = 0.014;

pub struct FnfModPage {
    backdrop: crate::splash_ui::Backdrop,
    mods: Vec<FnfModInfo>,
    sel_mod: Option<usize>,
    sel_song: Option<usize>,
    sel_diff: usize,
    scroll_mods: Scroll,
    scroll_songs: Scroll,
    rows_mods: Vec<(usize, Rect)>,
    rows_songs: Vec<(usize, Rect)>,
    diff_rects: Vec<(usize, Rect)>,
    btn_import: DRectButton,
    btn_folder: DRectButton,
    btn_refresh: DRectButton,
    btn_play: DRectButton,
    next: Option<NextPage>,
    pending_play: Option<PlayRequest>,
    status: String,
    back_r: Rect,
}

fn fill_para(ui: &mut Ui, r: Rect, sk: f32, color: Color) {
    use lyon::math::point;
    let mut b = lyon::path::Path::builder();
    b.begin(point(r.x + sk, r.y));
    b.line_to(point(r.right() + sk, r.y));
    b.line_to(point(r.right(), r.bottom()));
    b.line_to(point(r.x, r.bottom()));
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

impl FnfModPage {
    pub fn new() -> Self {
        let mut page = Self {
            backdrop: crate::splash_ui::Backdrop::new(),
            mods: Vec::new(),
            sel_mod: None,
            sel_song: None,
            sel_diff: 0,
            scroll_mods: Scroll::new().use_clip(ClipType::None),
            scroll_songs: Scroll::new().use_clip(ClipType::None),
            rows_mods: Vec::new(),
            rows_songs: Vec::new(),
            diff_rects: Vec::new(),
            btn_import: DRectButton::new().with_delta(-0.004),
            btn_folder: DRectButton::new().with_delta(-0.004),
            btn_refresh: DRectButton::new().with_delta(-0.004),
            btn_play: DRectButton::new().with_delta(-0.006),
            next: None,
            pending_play: None,
            status: String::new(),
            back_r: Rect::default(),
        };
        page.refresh();
        page
    }

    fn refresh(&mut self) {
        self.mods = mods::scan_mods();
        if let Some(i) = self.sel_mod {
            if i >= self.mods.len() {
                self.sel_mod = None;
                self.sel_song = None;
            }
        }
        if self.sel_mod.is_none() {
            // 默认选第一个有歌的模组
            self.sel_mod = self.mods.iter().position(|m| !m.songs.is_empty()).or(if self.mods.is_empty() { None } else { Some(0) });
        }
        self.clamp_selection();
    }

    fn clamp_selection(&mut self) {
        let Some(mi) = self.sel_mod else {
            self.sel_song = None;
            self.sel_diff = 0;
            return;
        };
        let songs = &self.mods[mi].songs;
        if songs.is_empty() {
            self.sel_song = None;
            self.sel_diff = 0;
            return;
        }
        let si = self.sel_song.unwrap_or(0).min(songs.len() - 1);
        self.sel_song = Some(si);
        let n = songs[si].charts.len().max(1);
        if self.sel_diff >= n {
            self.sel_diff = 0;
        }
    }

    fn current_song(&self) -> Option<(&FnfModInfo, &mods::FnfSongEntry, String)> {
        let m = self.mods.get(self.sel_mod?)?;
        let s = m.songs.get(self.sel_song?)?;
        let diff = s
            .charts
            .get(self.sel_diff.min(s.charts.len().saturating_sub(1)))
            .map(|c| c.difficulty.clone())?;
        Some((m, s, diff))
    }

    fn import_zip(&mut self) {
        #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
        {
            let Some(path) = rfd::FileDialog::new()
                .set_title("选择 FNF 模组压缩包")
                .add_filter("ZIP 压缩包", &["zip"])
                .pick_file()
            else {
                return;
            };
            self.status = match install_zip(&path) {
                Ok(name) => {
                    self.refresh();
                    format!("已导入模组：{name}")
                }
                Err(err) => format!("导入失败：{err}"),
            };
        }
        #[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos"))]
        {
            self.status = "当前平台请手动把模组文件夹放到模组目录".into();
        }
    }

    fn open_folder(&mut self) {
        let dir = mods::mods_root();
        let _ = fs::create_dir_all(&dir);
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("explorer").arg(&dir).spawn();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open").arg(&dir).spawn();
        }
        #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android"), not(target_os = "ios")))]
        {
            let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
        }
        self.status = format!("模组目录：{}", dir.display());
    }

    fn start_play(&mut self) {
        let Some((m, s, diff)) = self.current_song() else {
            self.status = "还没有可玩的谱面".into();
            return;
        };
        let (m, s) = (m.clone(), s.clone());
        let audio = s.audio(&m.dir);
        if audio.inst.is_none() {
            show_message("提示：这首歌没有找到 Inst 音频，将静音播放（只有谱面）").ok();
        }
        self.pending_play = Some(PlayRequest {
            mod_info: m,
            song: s,
            difficulty: diff,
        });
    }

    fn list_mods_rect(ui: &Ui) -> Rect {
        Rect::new(-0.66, -ui.top + 0.30, 0.58, ui.top * 2. - 0.40)
    }

    fn panel_rect(ui: &Ui) -> Rect {
        Rect::new(-0.04, -ui.top + 0.30, 0.70, ui.top * 2. - 0.40)
    }
}

fn install_zip(zip_path: &Path) -> Result<String> {
    let file = fs::File::open(zip_path).with_context(|| "打开 zip 失败")?;
    let mut archive = zip::ZipArchive::new(file).context("不是有效的 zip 压缩包")?;
    // 剥掉压缩包里唯一的一层根目录
    let mut roots = std::collections::HashSet::new();
    for i in 0..archive.len() {
        if let Ok(e) = archive.by_index(i) {
            if let Some(first) = e.name().split('/').next() {
                if !first.is_empty() {
                    roots.insert(first.to_string());
                }
            }
        }
    }
    let single = roots.len() == 1;
    let name = zip_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "mod".into());
    let root = mods::mods_root();
    fs::create_dir_all(&root)?;
    let dest = root.join(&name);
    if dest.exists() {
        return Err(anyhow!("模组「{name}」已存在，请先删除旧版本或改名压缩包"));
    }
    fs::create_dir_all(&dest)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let raw = entry.name().to_string();
        let rel = if single {
            raw.splitn(2, '/').nth(1).unwrap_or("").to_string()
        } else {
            raw.clone()
        };
        if rel.is_empty() {
            continue;
        }
        // 防 zip slip
        if rel.split('/').any(|c| c == "..") {
            continue;
        }
        let out = dest.join(&rel);
        if entry.is_dir() || raw.ends_with('/') {
            fs::create_dir_all(&out).ok();
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent).ok();
            }
            let mut f = fs::File::create(&out)?;
            std::io::copy(&mut entry, &mut f)?;
        }
    }
    Ok(name)
}

impl Page for FnfModPage {
    fn label(&self) -> Cow<'static, str> {
        "".into()
    }

    fn can_play_bgm(&self) -> bool {
        // 模组管理页不播主页 BGM（之后要进 FNF 音乐，避免重叠）
        true
    }

    fn enter(&mut self, _s: &mut SharedState) -> Result<()> {
        Ok(())
    }

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        self.scroll_mods.update(s.t);
        self.scroll_songs.update(s.t);
        Ok(())
    }

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        let t = s.t;
        let bk = self.back_r;
        if touch.position.x >= bk.x
            && touch.position.x <= bk.right()
            && touch.position.y >= bk.y
            && touch.position.y <= bk.bottom()
        {
            return Ok(false);
        }
        if self.btn_import.touch(touch, t) {
            self.import_zip();
            return Ok(true);
        }
        if self.btn_folder.touch(touch, t) {
            self.open_folder();
            return Ok(true);
        }
        if self.btn_refresh.touch(touch, t) {
            self.refresh();
            self.status = format!("已刷新，共 {} 个模组", self.mods.len());
            return Ok(true);
        }
        if self.btn_play.touch(touch, t) {
            self.start_play();
            return Ok(true);
        }
        let mods_scroll = self.scroll_mods.touch(touch, t);
        let songs_scroll = self.scroll_songs.touch(touch, t);
        if touch.phase == TouchPhase::Ended && !mods_scroll && !songs_scroll {
            for (i, r) in &self.rows_mods {
                if r.contains(touch.position) {
                    self.sel_mod = Some(*i);
                    self.sel_song = None;
                    self.sel_diff = 0;
                    self.clamp_selection();
                    self.scroll_songs.y_scroller.offset = 0.;
                    return Ok(true);
                }
            }
            for (i, r) in &self.rows_songs {
                if r.contains(touch.position) {
                    if self.sel_song != Some(*i) {
                        self.sel_song = Some(*i);
                        self.sel_diff = 0;
                    }
                    return Ok(true);
                }
            }
            for (i, r) in &self.diff_rects {
                if r.contains(touch.position) {
                    self.sel_diff = *i;
                    return Ok(true);
                }
            }
        }
        Ok(mods_scroll || songs_scroll)
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        self.back_r = ui.back_rect();
        let art = crate::splash_ui::key_art();
        self.backdrop.draw(ui, art.as_ref(), macroquad::time::get_time() as f32, 1.0);
        let top = -ui.top;
        let bottom = ui.top;
        ui.fill_rect(Rect::new(-1., top, 2., 2. * ui.top), Color::new(0.02, 0.025, 0.03, 0.66));

        // 标题
        {
            let mut txt = ui.text("FNF 模组管理").pos(-0.66, top + 0.12).anchor(0., 0.5).size(0.54).color(WHITE).no_baseline();
            let r = txt.measure();
            let plate = Rect::new(r.x - 0.016, r.y - 0.008, r.w + 0.032, r.h + 0.016);
            txt.ui.fill_path(&plate.rounded(0.01), semi_black(0.4));
            txt.draw_using(&BOLD_FONT);
        }
        ui.fill_rect(Rect::new(-0.66, top + 0.195, 0.42, 0.0016), semi_white(0.35));
        ui.text(format!("FNF MODS · {}", self.mods.len()))
            .pos(-0.22, top + 0.19)
            .anchor(0., 0.5)
            .size(0.24)
            .color(semi_white(0.35))
            .draw();

        // 右上三个功能按钮
        let bw = 0.26;
        let bh = 0.075;
        let by = top + 0.10;
        let r_import = Rect::new(0.66 - bw, by, bw, bh);
        let r_folder = Rect::new(r_import.x - 0.015 - bw, by, bw, bh);
        let r_refresh = Rect::new(r_folder.x - 0.015 - bw, by, bw, bh);
        let mut draw_small_btn = |ui: &mut Ui, r: Rect, label: &str| {
            ui.fill_path(&r.rounded(0.03), Color::new(0.06, 0.065, 0.08, 0.85));
            ui.text(label)
                .pos(r.center().x, r.center().y)
                .anchor(0.5, 0.5)
                .size(0.24)
                .color(semi_white(0.85))
                .draw();
        };
        let import_label = "导入模组 (zip)";
        let folder_label = "打开模组文件夹";
        let refresh_label = "刷新";
        self.btn_import.build(ui, t, r_import, |ui, _| draw_small_btn(ui, r_import, import_label));
        self.btn_folder.build(ui, t, r_folder, |ui, _| draw_small_btn(ui, r_folder, folder_label));
        self.btn_refresh.build(ui, t, r_refresh, |ui, _| draw_small_btn(ui, r_refresh, refresh_label));

        // 状态条
        if !self.status.is_empty() {
            ui.text(&self.status)
                .pos(-0.66, top + 0.245)
                .anchor(0., 0.5)
                .size(0.21)
                .color(semi_white(0.6))
                .draw();
        }

        // ===== 左侧：模组列表 =====
        let list = Self::list_mods_rect(ui);
        let off = self.scroll_mods.y_scroller.offset;
        let step = ROW_H + ROW_GAP;
        self.rows_mods = (0..self.mods.len())
            .map(|i| (i, Rect::new(list.x, list.y + i as f32 * step - off, list.w, ROW_H)))
            .filter(|(_, r)| r.bottom() >= list.y - 0.02 && r.y <= list.bottom() + 0.02)
            .collect();
        let content_h = self.mods.len() as f32 * step + 0.02;
        self.scroll_mods.size((list.w, list.h));
        let sel_mod = self.sel_mod;
        self.scroll_mods.render(ui, |ui| {
            for (i, m) in self.mods.iter().enumerate() {
                let r = Rect::new(list.x, list.y + i as f32 * step - off, list.w, ROW_H);
                if r.bottom() < list.y - 0.02 || r.y > list.bottom() + 0.02 {
                    continue;
                }
                let sk = r.h * 0.22;
                let selected = sel_mod == Some(i);
                fill_para(ui, r, sk, if selected { Color::new(0.10, 0.12, 0.17, 0.95) } else { Color::new(0.035, 0.037, 0.046, 0.9) });
                stroke_para(ui, r, sk, if selected { 0.0022 } else { 0.0012 }, if selected { WHITE } else { semi_white(0.16) });
                ui.text(&m.name)
                    .pos(r.x + 0.03, r.center().y - 0.018)
                    .anchor(0., 0.5)
                    .size(0.32)
                    .color(WHITE)
                    .no_baseline()
                    .draw();
                let sub = if m.songs.is_empty() {
                    "无可识别谱面".to_string()
                } else {
                    format!("{} 首 · {}", m.songs.len(), m.author)
                };
                ui.text(&sub)
                    .pos(r.x + 0.03, r.center().y + 0.025)
                    .anchor(0., 0.5)
                    .size(0.2)
                    .color(semi_white(0.45))
                    .draw();
            }
            (list.w, content_h)
        });

        // ===== 右侧：当前模组的歌曲 =====
        let panel = Self::panel_rect(ui);
        if self.mods.is_empty() {
            ui.text("还没有安装 FNF 模组")
                .pos(panel.center().x, panel.y + 0.5 * panel.h - 0.1)
                .anchor(0.5, 0.5)
                .size(0.4)
                .color(semi_white(0.8))
                .draw();
            let dir = mods::mods_root();
            ui.text(format!("把模组文件夹放进：{}", dir.display()))
                .pos(panel.center().x, panel.center().y + 0.01)
                .anchor(0.5, 0.5)
                .size(0.23)
                .color(semi_white(0.5))
                .draw();
            ui.text("或点右上角「导入模组 (zip)」选压缩包安装")
                .pos(panel.center().x, panel.center().y + 0.06)
                .anchor(0.5, 0.5)
                .size(0.23)
                .color(semi_white(0.5))
                .draw();
            return Ok(());
        }
        let Some(mi) = self.sel_mod else { return Ok(()) };
        let m = &self.mods[mi];
        // 头部
        ui.text(&m.name)
            .pos(panel.x + 0.02, panel.y - 0.045)
            .anchor(0., 0.5)
            .size(0.38)
            .color(WHITE)
            .no_baseline()
            .draw();
        ui.text(m.dir.to_string_lossy())
            .pos(panel.x + 0.02, panel.y + 0.005)
            .anchor(0., 0.5)
            .size(0.19)
            .color(semi_white(0.4))
            .draw();

        let songs_area = Rect::new(panel.x, panel.y + 0.05, panel.w, panel.h - 0.05 - 0.12);
        let off2 = self.scroll_songs.y_scroller.offset;
        self.rows_songs = (0..m.songs.len())
            .map(|i| (i, Rect::new(songs_area.x, songs_area.y + i as f32 * step - off2, songs_area.w, ROW_H)))
            .filter(|(_, r)| r.bottom() >= songs_area.y - 0.02 && r.y <= songs_area.bottom() + 0.02)
            .collect();
        let content_h2 = m.songs.len() as f32 * step + 0.02;
        self.scroll_songs.size((songs_area.w, songs_area.h));
        let sel_song = self.sel_song;
        self.scroll_songs.render(ui, |ui| {
            for (i, song) in m.songs.iter().enumerate() {
                let r = Rect::new(songs_area.x, songs_area.y + i as f32 * step - off2, songs_area.w, ROW_H);
                if r.bottom() < songs_area.y - 0.02 || r.y > songs_area.bottom() + 0.02 {
                    continue;
                }
                let sk = r.h * 0.22;
                let selected = sel_song == Some(i);
                fill_para(ui, r, sk, if selected { Color::new(0.10, 0.12, 0.17, 0.95) } else { Color::new(0.035, 0.037, 0.046, 0.9) });
                stroke_para(ui, r, sk, if selected { 0.0022 } else { 0.0012 }, if selected { WHITE } else { semi_white(0.16) });
                ui.text(&song.title)
                    .pos(r.x + 0.03, r.center().y - 0.018)
                    .anchor(0., 0.5)
                    .size(0.34)
                    .color(WHITE)
                    .no_baseline()
                    .draw();
                let diffs: Vec<String> = song.charts.iter().map(|c| c.difficulty.clone()).collect();
                let sub = if song.artist.is_empty() {
                    format!("难度：{}", diffs.join(" / "))
                } else {
                    format!("{}   ·   难度：{}", song.artist, diffs.join(" / "))
                };
                ui.text(&sub)
                    .pos(r.x + 0.03, r.center().y + 0.025)
                    .anchor(0., 0.5)
                    .size(0.22)
                    .color(semi_white(0.5))
                    .draw();
            }
            (songs_area.w, content_h2)
        });

        // 底部：难度选择 + 开始
        let bottom_y = songs_area.bottom() + 0.035;
        self.diff_rects.clear();
        let chart_diffs: Vec<String> = self
            .current_song()
            .map(|(_, s, _)| s.charts.iter().map(|c| c.difficulty.clone()).collect())
            .unwrap_or_default();
        let cur_diff = self.current_song().map(|(_, _, d)| d).unwrap_or_default();
        {
            let mut x = panel.x + 0.02;
            for (i, diff) in chart_diffs.iter().enumerate() {
                let label = crate::fnf::chart::difficulty_label(diff);
                let w = 0.135;
                let r = Rect::new(x, bottom_y, w, 0.07);
                let sel = *diff == cur_diff;
                ui.fill_path(&r.rounded(0.025), if sel { WHITE } else { Color::new(0.06, 0.065, 0.08, 0.85) });
                ui.text(&label)
                    .pos(r.center().x, r.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.24)
                    .color(if sel { Color::new(0.06, 0.06, 0.08, 1.) } else { semi_white(0.75) })
                    .draw();
                self.diff_rects.push((i, r));
                x += w + 0.012;
            }
        }
        // 开始按钮（右下角）
        let r_play = Rect::new(panel.right() - 0.30, bottom_y - 0.015, 0.30, 0.10);
        self.btn_play.build_para(ui, t, r_play, r_play.h * 0.22, |ui, _| {
            let sk = r_play.h * 0.22;
            fill_para(ui, r_play, sk, WHITE);
            ui.text("开始游戏 ▶")
                .pos(r_play.center().x + sk * 0.5, r_play.center().y)
                .anchor(0.5, 0.5)
                .size(0.3)
                .color(Color::new(0.06, 0.06, 0.08, 1.))
                .draw();
        });

        // 操作提示
        ui.text("4K 定轨：左侧 4 轨对手自动演出，右侧 4 轨玩家操作（方向键 / WASD，或点玩家轨）   游戏中 Esc 返回")
            .pos(-0.66, bottom - 0.04)
            .anchor(0., 0.5)
            .size(0.21)
            .color(semi_white(0.45))
            .draw();

        Ok(())
    }

    fn next_page(&mut self) -> NextPage {
        self.next.take().unwrap_or_default()
    }

    fn next_scene(&mut self, _s: &mut SharedState) -> prpr::scene::NextScene {
        let Some(req) = self.pending_play.take() else { return prpr::scene::NextScene::None };
        match prepare_scene(&req) {
            Ok(scene) => prpr::scene::NextScene::Overlay(Box::new(scene)),
            Err(err) => {
                show_error(err);
                prpr::scene::NextScene::None
            }
        }
    }
}