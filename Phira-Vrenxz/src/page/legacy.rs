//! [老 UI] Phira 原版界面（1.3.2 时期的 `page` 层，取自提交 `167e3eb`）。
//!
//! 1.3.3PRO 开始这套界面被改成斜切风格，这里把原版整套页面留在 `page::legacy`
//! 模块下，运行时由 `config.legacy_ui` 决定 `MainScene` 先加载哪一套首页；
//! 之后所有跳转都在本模块内部闭环，新页面不会被加载。
//!
//! 老文件里的 `use super::{Page, SharedState, ...}` 在本模块内 `super` = `page::legacy`，
//! 所以这里把新版 `page.rs` 的公共定义再导出一次，老代码不用改。

pub(crate) use crate::page::{
    load_font_with_cksum, set_bold_font, ChartItem, Fader, Illustration, NextPage, Page, SFader, SharedState,
    BOLD_FONT_CKSUM,
};

mod achievement;
mod coll;
mod event;
mod extension;
mod favorites;
mod home;
mod library;
mod message;
mod offset;
mod respack;
mod settings;

pub use achievement::AchievementPage;
pub use coll::CollectionPage;
pub use event::EventPage;
pub use extension::ExtensionPage;
pub use favorites::FavoritesPage;
pub use home::HomePage;
pub use library::{ExportInfo, LibraryPage};
pub use message::MessagePage;
pub use offset::OffsetPage;
pub use respack::{ResPackItem, ResPackPage};
pub use settings::SettingsPage;
