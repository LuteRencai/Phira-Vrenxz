//! 主页角色（Phira 原版角色立绘 + 玩家自定义）
//!
//! 数据存在 `Data::character`：`None` = 主页不显示角色（默认）。
//! 立绘有两种来源：
//! - 内置：`illust` 为空或 `"@"`，用 `assets/characters/{id}.png`（编译期嵌入）
//! - 自定义：`illust` 是相对 `data/` 的路径（玩家导入的图片会被拷进 `data/character/`）

use crate::dir;
use anyhow::{Context, Result};
use image::DynamicImage;
use macroquad::prelude::Rect;
use prpr::ui::Ui;
use serde::{Deserialize, Serialize};

/// 一个内置角色（对应 Phira 原版的角色立绘）
pub struct BuiltinCharacter {
    pub id: &'static str,
    pub name: &'static str,
    pub intro: &'static str,
    pub artist: &'static str,
    pub designer: &'static str,
    pub png: &'static [u8],
}

/// Phira 原版的四个看板角色（立绘取自 Phira 0.8.2 的 `res/*.char`，已解密为 PNG）
pub const BUILTINS: &[BuiltinCharacter] = &[
    BuiltinCharacter {
        id: "shee",
        name: "夕",
        intro: "自断壁残垣中传来的歌声，被繁复乐章所萦绕的，韵律的形状。仿佛奇迹本身，无法用一切已知定律刻画的谜之少女。\n来自未来，却让人觉着似乎是某种与世间本质关联、恒久的存在。无妨，一切无形和有形的附着已随少女的记忆模糊淡去，不见所踪。\n翩翩然如禽羽的她，在声乐交织的梦中，看见的又是什么呢？",
        artist: "清水QR",
        designer: "清水QR",
        png: include_bytes!("../../assets/characters/shee.png"),
    },
    BuiltinCharacter {
        id: "fred",
        name: "芙莱（正装）",
        intro: "",
        artist: "清水QR",
        designer: "清水QR",
        png: include_bytes!("../../assets/characters/fred.png"),
    },
    BuiltinCharacter {
        id: "fred2",
        name: "芙莱",
        intro: "",
        artist: "一大瓶的药瓶",
        designer: "清水QR",
        png: include_bytes!("../../assets/characters/fred2.png"),
    },
    BuiltinCharacter {
        id: "jed",
        name: "杰德",
        intro: "",
        artist: "清水QR",
        designer: "清水QR",
        png: include_bytes!("../../assets/characters/jed.png"),
    },
];

pub fn builtin(id: &str) -> Option<&'static BuiltinCharacter> {
    BUILTINS.iter().find(|it| it.id == id)
}

/// 当前主页角色（可选）
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Character {
    /// 内置角色 id；自定义立绘时也保留它（重置立绘时退回内置）
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub intro: String,
    /// 画师 / 设计，空 = 用内置角色的
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub designer: String,
    /// "" / "@" = 用内置立绘；其它 = 相对 `data/` 的路径
    #[serde(default)]
    pub illust: String,
    /// 立绘微调：[dx, dy, 缩放倍率]（屏幕单位，与 HUD 自定义同一坐标）
    #[serde(default = "default_adjust")]
    pub illu_adjust: [f32; 3],
}

fn default_adjust() -> [f32; 3] {
    [0., 0., 1.]
}

impl Default for Character {
    fn default() -> Self {
        Self {
            id: "shee".to_owned(),
            name: String::new(),
            intro: String::new(),
            artist: String::new(),
            designer: String::new(),
            illust: String::new(),
            illu_adjust: default_adjust(),
        }
    }
}

impl Character {
    /// 从内置角色建一个默认配置（名字/简介会用内置文案）
    pub fn from_builtin(id: &str) -> Option<Self> {
        let b = builtin(id)?;
        Some(Self {
            id: b.id.to_owned(),
            name: b.name.to_owned(),
            intro: b.intro.to_owned(),
            artist: String::new(),
            designer: String::new(),
            illust: String::new(),
            illu_adjust: default_adjust(),
        })
    }

    pub fn builtin_def(&self) -> Option<&'static BuiltinCharacter> {
        builtin(&self.id)
    }

    /// 老存档里可能出现认不出来的 id：那样名字 / 简介 / 内置立绘全部取不到，
    /// 界面上就是空着一行（要重新选一次角色才有名字）。这里统一纠正回第一个内置角色。
    pub fn normalized(mut self) -> Self {
        if self.builtin_def().is_none() {
            self.id = BUILTINS[0].id.to_owned();
        }
        self
    }

    /// 名字：自定义优先，其次是内置名
    pub fn display_name(&self) -> &str {
        if !self.name.trim().is_empty() {
            return self.name.as_str();
        }
        self.builtin_def().map(|it| it.name).unwrap_or("")
    }

    pub fn display_intro(&self) -> &str {
        if !self.intro.trim().is_empty() {
            return self.intro.as_str();
        }
        self.builtin_def().map_or("", |it| it.intro)
    }

    pub fn artist(&self) -> &str {
        if !self.artist.trim().is_empty() {
            return self.artist.as_str();
        }
        self.builtin_def().map_or("", |it| it.artist)
    }

    pub fn designer(&self) -> &str {
        if !self.designer.trim().is_empty() {
            return self.designer.as_str();
        }
        self.builtin_def().map_or("", |it| it.designer)
    }

    /// 是否在用玩家导入的立绘
    pub fn has_custom_illust(&self) -> bool {
        !(self.illust.is_empty() || self.illust == "@" || self.illust.starts_with('@'))
    }

    /// 立绘缓存键（换了角色或换了立绘都要重新解码）
    pub fn key(&self) -> String {
        format!("{}|{}", self.id, self.illust)
    }

    /// 自定义立绘的绝对路径
    pub fn illust_path(&self) -> Option<String> {
        if !self.has_custom_illust() {
            return None;
        }
        let root = dir::root().ok()?;
        Some(format!("{root}/{}", self.illust))
    }

    pub fn load_illust(&self) -> Result<DynamicImage> {
        if let Some(path) = self.illust_path() {
            let bytes = std::fs::read(&path).with_context(|| format!("无法读取立绘 {path}"))?;
            return image::load_from_memory(&bytes).context("立绘不是有效的图片");
        }
        let bytes = self
            .builtin_def()
            .map(|it| it.png)
            .context("这个角色没有内置立绘")?;
        image::load_from_memory(bytes).context("内置立绘损坏")
    }
}

/// 把玩家选的图片拷进 `data/character/`，返回相对 `data/` 的路径。
pub fn import_illust(src: &str) -> Result<String> {
    let raw = std::fs::read(src).with_context(|| format!("无法读取 {src}"))?;
    // 先验证是图片，避免把无关文件拷进去之后主页解码失败
    image::load_from_memory(&raw).context("选择的文件不是图片")?;

    let ext = std::path::Path::new(src)
        .extension()
        .and_then(|it| it.to_str())
        .map(|it| it.to_ascii_lowercase())
        .filter(|it| matches!(it.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp"))
        .unwrap_or_else(|| "png".to_owned());

    let root = dir::root()?;
    let sub = format!("{root}/character");
    std::fs::create_dir_all(&sub).context("无法创建角色目录")?;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|it| it.as_millis())
        .unwrap_or(0);
    let rel = format!("character/illust_{stamp}.{ext}");
    std::fs::write(format!("{root}/{rel}"), &raw).context("无法保存立绘")?;
    Ok(rel)
}

/// 当前选中的角色（没有就是 None）
pub fn current() -> Option<Character> {
    crate::get_data().character.clone().map(Character::normalized)
}

/// 立绘基准框，与 Phira 原版 home 完全一致：`Rect::new(-1. + 0.14 * cp, -ui.top + 0.12, 1., 1.7)`
/// `screen_p` 是角色详情展开进度（0 = 主页，1 = 详情），展开时立绘左移一点
pub fn base_rect(ui: &Ui, screen_p: f32) -> Rect {
    Rect::new(-1. + 0.14 * screen_p, -ui.top + 0.12, 1., 1.7)
}

/// 叠加了玩家调整（平移 + 缩放，以中心为基准）之后的立绘落点
pub fn art_rect(ui: &Ui, c: Option<&Character>, screen_p: f32) -> Rect {
    let b = base_rect(ui, screen_p);
    let (dx, dy, sc) = match c {
        Some(c) => (c.illu_adjust[0], c.illu_adjust[1], c.illu_adjust[2]),
        None => (0., 0., 1.),
    };
    let sc = if sc.is_finite() && sc > 0. { sc.clamp(0.4, 2.6) } else { 1. };
    let w = b.w * sc;
    let h = b.h * sc;
    let cx = b.center().x + if dx.is_finite() { dx } else { 0. };
    let cy = b.center().y + if dy.is_finite() { dy } else { 0. };
    Rect::new(cx - w * 0.5, cy - h * 0.5, w, h)
}
