//! 把 BEST 30 画成一张可分享的 PNG。
//!
//! 纯 CPU 渲染（fontdue 描字形 + 自己合成 RGBA + image 存盘），
//! 不碰 GL，也就不受视口、render target、字体图集这些影响，出图尺寸固定 1080×1540。

use crate::phiscore::{self, B30};
use anyhow::{anyhow, Result};
use fontdue::{Font, FontSettings};
use std::path::PathBuf;

pub const W: usize = 1080;
pub const H: usize = 1540;

#[derive(Clone, Copy)]
struct C(f32, f32, f32, f32);

const GOLD: C = C(1.00, 0.85, 0.30, 1.);
const FG: C = C(0.96, 0.96, 0.97, 1.);

fn gray(a: f32) -> C {
    C(1., 1., 1., a)
}

fn level_color(level: usize) -> C {
    match level {
        0 => C(0.31, 0.78, 0.35, 1.),
        1 => C(0.06, 0.55, 1.00, 1.),
        2 => C(1.00, 0.05, 0.08, 1.),
        _ => C(0.16, 0.16, 0.18, 1.),
    }
}

struct Canvas {
    buf: Vec<u8>,
}

impl Canvas {
    fn new() -> Self {
        let mut buf = vec![0u8; W * H * 4];
        // 冷黑渐变背景
        for y in 0..H {
            let t = y as f32 / H as f32;
            let c = C(
                0.062 - 0.034 * t,
                0.068 - 0.038 * t,
                0.082 - 0.046 * t,
                1.,
            );
            for x in 0..W {
                let i = (y * W + x) * 4;
                buf[i] = (c.0 * 255.) as u8;
                buf[i + 1] = (c.1 * 255.) as u8;
                buf[i + 2] = (c.2 * 255.) as u8;
                buf[i + 3] = 255;
            }
        }
        Self { buf }
    }

    #[inline]
    fn blend(&mut self, x: i64, y: i64, c: C, cover: f32) {
        if x < 0 || y < 0 || x >= W as i64 || y >= H as i64 {
            return;
        }
        let a = (c.3 * cover).clamp(0., 1.);
        if a <= 0. {
            return;
        }
        let i = (y as usize * W + x as usize) * 4;
        let ia = 1. - a;
        self.buf[i] = (self.buf[i] as f32 * ia + c.0 * 255. * a) as u8;
        self.buf[i + 1] = (self.buf[i + 1] as f32 * ia + c.1 * 255. * a) as u8;
        self.buf[i + 2] = (self.buf[i + 2] as f32 * ia + c.2 * 255. * a) as u8;
        self.buf[i + 3] = 255;
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: C) {
        let (x0, x1) = (x.round() as i64, (x + w).round() as i64);
        let (y0, y1) = (y.round() as i64, (y + h).round() as i64);
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.blend(xx, yy, c, 1.);
            }
        }
    }

    fn text_width(font: &Font, s: &str, size: f32) -> f32 {
        s.chars()
            .filter(|ch| font.has_glyph(*ch))
            .map(|ch| font.metrics(ch, size).advance_width)
            .sum()
    }

    fn text(&mut self, font: &Font, s: &str, x: f32, baseline: f32, size: f32, c: C, align: Align) {
        let w = Self::text_width(font, s, size);
        let mut pen = match align {
            Align::Left => x,
            Align::Right => x - w,
            Align::Center => x - w / 2.,
        };
        for ch in s.chars() {
            if !font.has_glyph(ch) {
                continue;
            }
            let (m, bitmap) = font.rasterize(ch, size);
            let gx = pen + m.xmin as f32;
            let top = baseline - (m.ymin + m.height as i32) as f32;
            for row in 0..m.height {
                for col in 0..m.width {
                    let cover = bitmap[row * m.width + col] as f32 / 255.;
                    if cover > 0. {
                        self.blend(
                            (gx + col as f32).round() as i64,
                            (top + row as f32).round() as i64,
                            c,
                            cover,
                        );
                    }
                }
            }
            pen += m.advance_width;
        }
    }
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Right,
    Center,
}

fn fit(font: &Font, s: &str, size: f32, max_w: f32) -> String {
    if Canvas::text_width(font, s, size) <= max_w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        let mut probe = out.clone();
        probe.push(ch);
        probe.push('…');
        if Canvas::text_width(font, &probe, size) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

fn load_font() -> Result<Font> {
    let mut last: Option<String> = None;
    for p in ["data/bold.ttf", "bold.ttf"] {
        match std::fs::read(p) {
            Ok(bytes) => match Font::from_bytes(bytes, FontSettings::default()) {
                Ok(f) => return Ok(f),
                Err(e) => last = Some(format!("{p}: {e}")),
            },
            Err(e) => last = Some(format!("{p}: {e}")),
        }
    }
    Err(anyhow!(
        "加载字体失败（{}）",
        last.unwrap_or_else(|| "data/bold.ttf 不存在".into())
    ))
}

pub fn export(b30: &B30) -> Result<PathBuf> {
    let font = load_font()?;
    let mut cv = Canvas::new();

    // 顶部金色细线
    cv.rect(0., 0., W as f32, 5., GOLD);

    // 标题区
    cv.text(&font, "BEST 30", 64., 122., 78., FG, Align::Left);
    cv.text(&font, &b30.nickname, 66., 178., 34., gray(0.62), Align::Left);
    cv.text(
        &font,
        &format!("{:.4}", b30.rks),
        1016.,
        152.,
        122.,
        FG,
        Align::Right,
    );
    cv.text(&font, "RANKING SCORE", 1016., 188., 22., gray(0.45), Align::Right);
    cv.rect(64., 214., 952., 3., GOLD);

    // 榜单：两列 × 15 行
    let rows = 15usize;
    let list_top = 244.;
    let row_h = 74.;
    let cols = [(56f32, 468f32), (556f32, 468f32)];

    for (n, play) in b30.plays.iter().enumerate().take(30) {
        let (cx, cw) = cols[(n / rows).min(1)];
        let y = list_top + (n % rows) as f32 * row_h;
        if n % 2 == 0 {
            cv.rect(cx, y, cw, row_h - 4., gray(0.030));
        }
        let lc = level_color(play.level);
        cv.rect(cx, y + 14., 4., 42., lc);

        cv.text(&font, &format!("{}", n + 1), cx + 14., y + 33., 20., gray(0.35), Align::Left);
        let name = fit(&font, &play.song, 28., 226.);
        cv.text(&font, &name, cx + 44., y + 34., 28., FG, Align::Left);

        let score_color = if play.score >= 1_000_000 {
            GOLD
        } else if play.fc {
            C(0.45, 0.78, 1.0, 1.)
        } else {
            FG
        };
        cv.text(
            &font,
            &format!("{}", play.score),
            cx + cw - 4.,
            y + 34.,
            26.,
            score_color,
            Align::Right,
        );

        // 第二行：难度块 / 定数 / 准度 / 单曲 rks
        let chip_y = y + 44.;
        cv.rect(cx + 44., chip_y, 34., 20., lc);
        cv.text(
            &font,
            phiscore::level_name(play.level),
            cx + 61.,
            chip_y + 16.,
            14.,
            C(1., 1., 1., 1.),
            Align::Center,
        );
        cv.text(&font, &format!("{:.1}", play.diff), cx + 88., chip_y + 17., 18., gray(0.72), Align::Left);
        cv.text(
            &font,
            &format!("{:.2}%", play.acc * 100.),
            cx + 146.,
            chip_y + 17.,
            18.,
            gray(0.62),
            Align::Left,
        );
        if play.score >= 1_000_000 {
            cv.text(&font, "PHI", cx + 220., chip_y + 17., 18., GOLD, Align::Left);
        } else if play.fc {
            cv.text(&font, "FC", cx + 220., chip_y + 17., 18., C(0.45, 0.78, 1.0, 1.), Align::Left);
        }
        cv.text(
            &font,
            &format!("{:.2}", play.rating),
            cx + cw - 4.,
            chip_y + 17.,
            20.,
            if play.rating >= 14. { GOLD } else { gray(0.88) },
            Align::Right,
        );
    }

    // 页脚
    cv.rect(64., 1406., 952., 1., gray(0.12));
    cv.text(
        &font,
        &format!("共 {} 条成绩 · 来自 Phigros 云存档", b30.total),
        64.,
        1442.,
        22.,
        gray(0.40),
        Align::Left,
    );
    cv.text(
        &font,
        "Phira-Vrenxz 1.3.31PRO",
        1016.,
        1442.,
        22.,
        gray(0.40),
        Align::Right,
    );

    let img = image::RgbaImage::from_raw(W as u32, H as u32, cv.buf)
        .ok_or_else(|| anyhow!("画布尺寸不对"))?;
    let dir = PathBuf::from(crate::dir::root()?);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("phi_b30_{stamp}.png"));
    img.save(&path)?;
    Ok(path)
}
